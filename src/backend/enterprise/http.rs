//! One deadline covers submission, polling, and result transfer. The cancellation
//! handle is also delivered if a submission finishes after the caller has left.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::{Operation, Result};

pub(in crate::backend) const POLL: Duration = Duration::from_millis(50);
const MAX_BODY: u64 = 64 * 1024 * 1024;

#[derive(Clone)]
pub(in crate::backend) struct Http(Agent);

pub(in crate::backend) struct Reply {
    pub status: u16,
    pub json: Json,
    pub location: Option<String>,
}

impl Http {
    pub fn new(trust_server_certificate: bool) -> Self {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .disable_verification(trust_server_certificate)
            .build();
        Self(Agent::new_with_config(
            Agent::config_builder()
                // The proxy the definition names, never one an allowed
                // connection's environment would choose (IFACE-023).
                .proxy(crate::backend::proxy::for_agent())
                .tls_config(tls)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        ))
    }

    pub fn request(
        &self,
        method: &str,
        url: &str,
        auth: Option<&str>,
        body: Option<&Json>,
        timeout: Duration,
    ) -> Result<Reply> {
        macro_rules! request {
            ($req:expr) => {{
                let req = $req
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json");
                if let Some(auth) = auth {
                    req.header("Authorization", auth)
                } else {
                    req
                }
            }};
        }
        let response = match method {
            "GET" => request!(self.0.get(url)).call(),
            "DELETE" => request!(self.0.delete(url)).call(),
            "POST" => request!(self.0.post(url))
                .content_type("application/json")
                .send(body.map(Json::to_string).unwrap_or_default()),
            _ => unreachable!(),
        };
        let mut response = response.map_err(|e| match e {
            ureq::Error::Timeout(_) => "request timed out".into(),
            _ => format!("REST request failed: {e}"),
        })?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("Location")
            .and_then(|s| s.to_str().ok())
            .map(String::from);
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| format!("could not read REST response: {e}"))?;
        let json = if bytes.is_empty() {
            Json::Null
        } else {
            match serde_json::from_slice(&bytes) {
                Ok(json) => json,
                Err(_) if !(200..300).contains(&status) => Json::Null,
                Err(_) => return Err("unexpected non-JSON REST response".into()),
            }
        };
        Ok(Reply { status, json, location })
    }
}

type Stop = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    aborted: bool,
    stop: Option<Stop>,
}

#[derive(Clone, Default)]
pub(in crate::backend) struct Job(Arc<Mutex<State>>);

impl Job {
    pub fn track(&self, stop: impl FnOnce() + Send + 'static) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.aborted {
            drop(state);
            stop();
            return Err("cancelled".into());
        }
        state.stop = Some(Box::new(stop));
        Ok(())
    }

    pub fn complete(&self) {
        self.0.lock().unwrap().stop = None;
    }

    /// The request for `reply` has ended. If gridpnt gave up on it (its own
    /// timeout fired, or the operation was cancelled or ran out of time), the
    /// server may still be running it, so the stop stays armed and runs when
    /// the worker returns its error. Otherwise the server is done with it.
    pub fn finished<T>(&self, op: &Operation, reply: &Result<T>) {
        let gave_up = matches!(reply, Err(e) if e == "request timed out") || op.remaining().is_err();
        if reply.is_ok() || !gave_up {
            self.complete();
        }
    }

    pub fn stop(&self) {
        let mut state = self.0.lock().unwrap();
        state.aborted = true;
        let stop = state.stop.take();
        drop(state);
        if let Some(stop) = stop {
            thread::spawn(stop);
        }
    }
}

/// Do `work` on its own thread and wait for it in short steps, so cancel and
/// timeout answer within one step even while the server says nothing.
pub(in crate::backend) fn run<T: Send + 'static>(
    op: &Operation,
    work: impl FnOnce(Operation, Job) -> Result<T> + Send + 'static,
) -> Result<T> {
    op.remaining()?;
    let job = Job::default();
    let worker_job = job.clone();
    let operation = op.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = work(operation, worker_job.clone());
        if result.is_err() {
            worker_job.stop();
        } else {
            worker_job.complete();
        }
        let _ = tx.send(result);
    });
    loop {
        let remaining = op.remaining().inspect_err(|_| job.stop())?;
        match rx.recv_timeout(POLL.min(remaining)) {
            Ok(result) => {
                op.remaining().inspect_err(|_| job.stop())?;
                return result.map_err(|e| if e == "request timed out" { op.timed_out() } else { e });
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                job.stop();
                return Err("REST worker stopped".into());
            }
        }
    }
}

/// Never attach credentials to a continuation supplied by another origin.
pub(in crate::backend) fn same_origin(base: &str, link: &str) -> Result<String> {
    use ureq::http::Uri;
    let base: Uri = base.parse().map_err(|_| "invalid statement URL")?;
    if link.contains(['\\', '#']) || link.starts_with("//") {
        return Err("invalid continuation URL".into());
    }
    let url = if link.starts_with('/') {
        format!("{}://{}{}", base.scheme().unwrap(), base.authority().unwrap(), link)
    } else if !link.contains("://") {
        let dir = base.path().rsplit_once('/').map_or("", |(d, _)| d);
        format!("{}://{}{dir}/{link}", base.scheme().unwrap(), base.authority().unwrap())
    } else {
        link.to_owned()
    };
    let uri: Uri = url.parse().map_err(|_| "invalid continuation URL")?;
    if uri.scheme() != base.scheme()
        || uri.authority() != base.authority()
        || uri.authority().is_some_and(|a| a.as_str().contains('@'))
    {
        return Err("refused cross-origin statement continuation".into());
    }
    Ok(url)
}

pub(in crate::backend) fn id(value: &Json) -> Option<String> {
    let id = value
        .as_str()
        .map(String::from)
        .or_else(|| value.as_u64().map(|n| n.to_string()))?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))).then_some(id)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use super::*;

    /// Whether `job.stop()` runs the stop that `finished` left armed.
    fn stop_runs(op: &Operation, reply: Result<()>) -> bool {
        let job = Job::default();
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        job.track(move || flag.store(true, Ordering::SeqCst)).unwrap();
        job.finished(op, &reply);
        job.stop();
        // The stop runs on its own thread.
        (0..100).any(|_| {
            thread::sleep(Duration::from_millis(5));
            ran.load(Ordering::SeqCst)
        })
    }

    #[test]
    fn a_request_gridpnt_gave_up_on_is_still_stopped_on_the_server() {
        let epoch = Arc::new(AtomicU64::new(0));
        let live = Operation::new(&epoch, Duration::from_secs(60));
        let expired = Operation::new(&epoch, Duration::ZERO);
        // The client's own timeout can fire just before the operation's.
        assert!(stop_runs(&live, Err("request timed out".into())));
        assert!(stop_runs(&expired, Err("stopped reading".into())));
        // An answer, or an error the server sent in time, ends it there.
        assert!(!stop_runs(&live, Ok(())));
        assert!(!stop_runs(&live, Err("[Kusto SEM0100] bad".into())));
        assert!(!stop_runs(&expired, Ok(())));
    }
}
