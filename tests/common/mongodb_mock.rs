//! Loopback OP_MSG server with an independent BSON reader and fixed SCRAM vectors.
#![allow(dead_code)]
#[path = "mongodb/bson.rs"]
mod bson;
#[path = "mongodb/scram.rs"]
mod scram;

use gridpnt::{backend::mongodb::MongoDb, config};
use serde_json::{Value as Json, json};
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

pub const SERVER_SECRET: &str = "CANARY_MONGO_SERVER_ONLY_864";
#[derive(Clone, Copy, Default)]
pub struct Options {
    pub legacy: bool,
    pub secondary: bool,
    pub replica: Option<&'static str>,
    pub mechanism: &'static str,
    pub bad_signature: bool,
    pub extra_exchange: bool,
    pub tls: bool,
    pub message_limit: Option<i32>,
    /// Answer like FerretDB, which does not know `authorizedDatabases`.
    pub ferretdb: bool,
    /// Answer like Azure Cosmos DB for MongoDB (RU): wire version 8 (4.2),
    /// the `globaldb` replica set name, no views, and collection entries
    /// without a `type` field.
    pub cosmos: bool,
}
#[derive(Default)]
struct State {
    requests: Mutex<Vec<(String, Json)>>,
    connections: AtomicUsize,
    closed_reads: AtomicUsize,
}
pub struct FakeMongo {
    pub port: u16,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeMongo {
    pub fn start() -> Self {
        Self::with(Options::default())
    }
    pub fn with(opts: Options) -> Self {
        let listen = TcpListener::bind("127.0.0.1:0").unwrap();
        listen.set_nonblocking(true).unwrap();
        let port = listen.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (s, done) = (state.clone(), stop.clone());
        let handle = thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                match listen.accept() {
                    Ok((stream, _)) => {
                        s.connections.fetch_add(1, Ordering::SeqCst);
                        let s = s.clone();
                        thread::spawn(move || {
                            let _ = serve(stream, &s, opts);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(2)),
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            state,
            stop,
            handle: Some(handle),
        }
    }
    pub fn settings(&self) -> config::MongoDb {
        config::MongoDb {
            seeds: vec![("127.0.0.1".into(), self.port)],
            user: None,
            auth_source: "admin".into(),
            database: "shop".into(),
            replica_set: None,
            sslmode: None,
            trust_server_certificate: false,
            tls: Default::default(),
            pins: vec![],
        }
    }
    pub fn backend(&self) -> MongoDb {
        MongoDb::from_config("mongo-test".into(), &self.settings()).unwrap()
    }
    pub fn requests(&self) -> Vec<(String, Json)> {
        self.state.requests.lock().unwrap().clone()
    }
    pub fn closed_reads(&self) -> usize {
        self.state.closed_reads.load(Ordering::SeqCst)
    }

    pub fn connections(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }
}
impl Drop for FakeMongo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.take().unwrap().join().unwrap();
    }
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}
fn serve(stream: TcpStream, state: &State, opts: Options) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut stream: Box<dyn Stream> = if opts.tls {
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls_pki_types::CertificateDer::from(
                    include_bytes!("mongodb/localhost.der").to_vec(),
                )],
                rustls_pki_types::PrivatePkcs8KeyDer::from(include_bytes!("mongodb/test-key.der").to_vec()).into(),
            )
            .unwrap();
        Box::new(rustls::StreamOwned::new(
            rustls::ServerConnection::new(Arc::new(config)).unwrap(),
            stream,
        ))
    } else {
        Box::new(stream)
    };
    let mut login = scram::Scram::default();
    let mut cursor = Cursor::default();
    loop {
        let mut h = [0; 16];
        if stream.read(&mut h[..1])? == 0 {
            return Ok(());
        }
        stream.read_exact(&mut h[1..])?;
        let size = i32::from_le_bytes(h[..4].try_into().unwrap());
        if !(26..=48_000_000).contains(&size) || h[12..] != 2013i32.to_le_bytes() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut msg = vec![0; size as usize - 16];
        stream.read_exact(&mut msg)?;
        if msg[..5] != [0; 5] {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let (name, cmd) = bson::decode(&msg[5..])?;
        state.requests.lock().unwrap().push((name.clone(), cmd.clone()));
        let body = match name.as_str() {
            "hello" if opts.legacy => json!({"ok":0,"code":59,"errmsg":"no such command"}),
            "hello" | "isMaster" => {
                let wire = if opts.cosmos { 8 } else { 17 };
                let mut hi = json!({"ok":1,"maxWireVersion":wire,"maxMessageSizeBytes":opts.message_limit.unwrap_or(48_000_000),"secondary":opts.secondary});
                hi[if opts.legacy { "ismaster" } else { "isWritablePrimary" }] = json!(!opts.secondary);
                if let Some(set) = opts.replica {
                    hi["setName"] = json!(set);
                }
                if opts.cosmos {
                    hi["setName"] = json!("globaldb");
                }
                if !opts.mechanism.is_empty() && !opts.legacy {
                    hi["saslSupportedMechs"] = json!([opts.mechanism]);
                }
                hi
            }
            "saslStart" | "saslContinue" => login.answer(&cmd, &opts),
            "listDatabases" if opts.ferretdb && cmd.get("authorizedDatabases").is_some() => {
                json!({"ok":0,"code":2,"codeName":"BadValue","errmsg":"authorizedDatabases is an unknown field"})
            }
            _ if !opts.mechanism.is_empty() && !login.authenticated => json!({"ok":0,"code":13,"errmsg":SERVER_SECRET}),
            "find" if cmd["find"] == "slow" => {
                let mut byte = [0];
                match stream.read(&mut byte) {
                    Ok(0) => {
                        state.closed_reads.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
                        state.closed_reads.fetch_add(1, Ordering::SeqCst);
                    }
                    other => {
                        other?;
                    }
                }
                return Ok(());
            }
            "find" if cmd["find"] == "broken" => {
                stream.write_all(&i32::MAX.to_le_bytes())?;
                stream.write_all(&[0; 12])?;
                return Ok(());
            }
            "listCollections" if opts.cosmos => {
                json!({"ok":1,"cursor":{"id":{"$long":0},"ns":format!("{}.$cmd.listCollections", cmd["$db"].as_str().unwrap_or("")),"firstBatch":[{"name":"people","options":{},"info":{"readOnly":false}}]}})
            }
            _ => cursor.answer(&name, &cmd),
        };
        // A response has exactly one body section.
        let encoded = bson::encode(&body);
        drop(body);
        let mut packet = ((21 + encoded.len()) as i32).to_le_bytes().to_vec();
        packet.extend(42i32.to_le_bytes());
        packet.extend(&h[4..8]);
        packet.extend(2013i32.to_le_bytes());
        packet.extend([0; 5]);
        packet.extend(encoded);
        stream.write_all(&packet)?;
        stream.flush()?;
    }
}

#[derive(Default)]
struct Cursor {
    docs: std::vec::IntoIter<Json>,
    ns: String,
    finish_empty: bool,
}
impl Cursor {
    fn page(&mut self, key: &str, n: usize) -> Json {
        let batch: Vec<_> = self.docs.by_ref().take(n.clamp(1, 2)).collect();
        let open = self.docs.len() > 0 || (self.finish_empty && !batch.is_empty());
        json!({"ok":1,"cursor":{"id":{"$long":if open {99}else{0}},"ns":self.ns,key:batch}})
    }
    fn answer(&mut self, name: &str, cmd: &Json) -> Json {
        let db = cmd["$db"].as_str().unwrap_or("");
        let target = cmd[name].as_str().unwrap_or("");
        let typed = json!({"_id":1,"a_name":"Ada","b_score":9.5,"c_photo":{"$bin":[222,173]},"d_missing":null});
        let mut batch = cmd["batchSize"]
            .as_u64()
            .or_else(|| cmd["cursor"]["batchSize"].as_u64())
            .unwrap_or(2) as usize;
        let mut collection = target;
        self.finish_empty = if name == "getMore" {
            self.finish_empty
        } else {
            target == "exact"
        };
        let rows = match name {
            "listDatabases" => {
                return json!({"ok":1,"databases":[{"name":"shop"},{"name":"admin"},{"name":"local"},{"name":"config"}]});
            }
            "listCollections" => {
                collection = "$cmd.listCollections";
                vec![
                    json!({"name":"people","type":"collection"}),
                    json!({"name":"adults","type":"view"}),
                    json!({"name":"we\"ird","type":"collection"}),
                ]
            }
            "listIndexes" => vec![json!({"name":"_id_","key":{"_id":1}})],
            "aggregate" if cmd["pipeline"][0].get("$sample").is_some() => {
                vec![json!({"id":1,"b":"v"}), json!({"_id":2,"b":null})]
            }
            "aggregate"
                if cmd["pipeline"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|s| s.get("$count").is_some())) =>
            {
                vec![]
            }
            "aggregate" => vec![json!({SERVER_SECRET:1})],
            "find" => match target {
                "many" | "exact" => (0..if target == "many" { 12 } else { 5 })
                    .map(|i| json!({"n":i}))
                    .collect(),
                // 17 documents of 1 MiB: past the byte budget (PERF-003).
                "wide" => (0..17).map(|_| json!({"w": "x".repeat(1 << 20)})).collect(),
                "people" => vec![typed],
                "sparse" => vec![json!({"x":1}), json!({"alpha":true}), json!({"_id":3,"x":"text"})],
                "large" => {
                    batch = 1;
                    vec![
                        json!({"s":"a".repeat(9*1024*1024)}),
                        json!({"s":"b".repeat(9*1024*1024)}),
                        json!({"s":"end"}),
                        json!({"s":"last"}),
                    ]
                }
                "error" => {
                    return json!({"ok":0.0,"code":2,"codeName":"BadValue","errmsg":format!("{SERVER_SECRET} [MySQL 1146]")});
                }
                "empty" => vec![],
                _ => vec![json!({"n":1})],
            },
            "getMore" => return self.page("nextBatch", batch),
            "killCursors" => return json!({"ok":1,"cursorsKilled":[99]}),
            "count" => return json!({"ok":1,"n":3}),
            "distinct" => return json!({"ok":1,"values":[1,2,3]}),
            "dbStats" | "collStats" => return json!({"ok":1,"size":32}),
            _ => return json!({"ok":0,"code":9,"errmsg":SERVER_SECRET}),
        };
        self.docs = rows.into_iter();
        self.ns = format!("{db}.{collection}");
        self.page("firstBatch", batch)
    }
}
