//! Publishing diagnostics: a thread of its own waits until a document's
//! changes settle, then sends what the guard and the language service say
//! about it (EDIT-007). Nothing is sent before the editor's `initialize`.

use std::collections::HashMap;
use std::io::Write;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use super::requests::Snapshot;
use super::rpc::{self, Outbox};
use super::service::Cancel;
use super::{Changed, DEBOUNCE, Shared, diagnostics, read};

/// Publish each changed document's diagnostics once its changes settle.
pub(super) fn publish_diagnostics<W: Write>(shared: &Shared, changes: Receiver<Changed>, outbox: &Outbox<W>) {
    let mut due: HashMap<String, Instant> = HashMap::new();
    loop {
        let wait = due.values().min().map_or(Duration::from_secs(3600), |at| {
            at.saturating_duration_since(Instant::now())
        });
        let stop = match changes.recv_timeout(wait) {
            Ok(Changed::Document(uri)) => {
                due.insert(uri, Instant::now() + DEBOUNCE);
                false
            }
            Ok(Changed::Closed(uri)) => {
                due.remove(&uri);
                if read(&shared.state).initialized {
                    outbox.notify(rpc::notification(
                        "textDocument/publishDiagnostics",
                        json!({ "uri": uri, "diagnostics": [] }),
                    ));
                }
                false
            }
            Ok(Changed::Stop) | Err(RecvTimeoutError::Disconnected) => true,
            Err(RecvTimeoutError::Timeout) => false,
        };
        let now = Instant::now();
        let ready: Vec<String> = due
            .iter()
            .filter(|(_, at)| stop || **at <= now)
            .map(|(uri, _)| uri.clone())
            .collect();
        for uri in ready {
            due.remove(&uri);
            publish(shared, &uri, outbox);
        }
        if stop {
            return;
        }
    }
}

/// Send the diagnostics of `uri` as the document stands now: problems with
/// its context, the guard's verdicts, and its language service's own.
pub(super) fn publish<W: Write>(shared: &Shared, uri: &str, outbox: &Outbox<W>) {
    // Nothing is sent before the editor has said hello (LSP's rule).
    if !read(&shared.state).initialized {
        return;
    }
    let Some(snapshot) = Snapshot::take(shared, uri) else {
        return;
    };
    let cancel = Cancel::default();
    let q = snapshot.query(&cancel);
    let text = &snapshot.document.text;
    let mut found = diagnostics::for_context(&snapshot.context);
    found.extend(
        snapshot
            .analysis
            .statements
            .iter()
            .filter_map(|statement| diagnostics::for_statement(text, statement, &snapshot.context)),
    );
    found.extend(snapshot.service().diagnostics(&q));
    let list: Vec<Json> = found
        .iter()
        .map(|d| {
            let mut json = json!({
                "range": snapshot.range(&d.range),
                "severity": d.severity as u8,
                "source": "gridpnt",
                "message": d.message,
            });
            if let Some(code) = &d.code {
                json["code"] = json!(code);
            }
            json
        })
        .collect();
    outbox.notify(rpc::notification(
        "textDocument/publishDiagnostics",
        json!({ "uri": uri, "version": snapshot.document.version, "diagnostics": list }),
    ));
}
