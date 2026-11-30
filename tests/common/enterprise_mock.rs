//! Shared HTTP framing and a small SQL fixture. Catalog queries run against
//! tables with the vendor's column names, including composite FK positions.
#![allow(dead_code)]

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gridpnt::backend::enterprise::{Credentials, EnterpriseBackend};
use gridpnt::backend::{db2, hana, oracle};
use gridpnt::config::{self, Kind};
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde_json::{Value as Json, json};

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub auth: String,
    pub body: Json,
}

pub struct Server {
    pub url: String,
    pub requests: Arc<Mutex<Vec<Request>>>,
    stopped: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}
impl Server {
    pub fn new(handle: impl Fn(&Request) -> (u16, Json) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let (end, log) = (stopped.clone(), requests.clone());
        let handle = Arc::new(handle);
        let worker = thread::spawn(move || {
            let mut workers = Vec::new();
            for stream in listener.incoming() {
                if end.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { break };
                let log = log.clone();
                let handle = handle.clone();
                workers.push(thread::spawn(move || {
                    let _ = serve(stream, |r| {
                        log.lock().unwrap().push(r.clone());
                        handle(r)
                    });
                }));
            }
            for worker in workers {
                worker.join().unwrap();
            }
        });
        Self {
            url: format!("http://{addr}"),
            requests,
            stopped,
            listener: Some(worker),
        }
    }

    pub fn wait_for(&self, pred: impl Fn(&Request) -> bool) {
        let start = Instant::now();
        while !self.requests.lock().unwrap().iter().any(&pred) {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "expected HTTP request was not received"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        self.listener.take().unwrap().join().unwrap();
    }
}

fn serve(mut stream: TcpStream, handle: impl FnOnce(&Request) -> (u16, Json)) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
        return Ok(());
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").into();
    let path = parts.next().unwrap_or("").into();
    let mut auth = String::new();
    let mut len = 0;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("Authorization") {
                auth = v.trim().into();
            }
            if k.eq_ignore_ascii_case("Content-Length") {
                len = v.trim().parse().unwrap();
            }
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body)?;
    let body = serde_json::from_slice(&body).unwrap_or(Json::Null);
    let (status, out) = handle(&Request {
        method,
        path,
        auth,
        body,
    });
    let bytes = serde_json::to_vec(&out).unwrap();
    write!(
        stream,
        "HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )?;
    stream.write_all(&bytes)
}

pub fn backend(ini: &str, creds: Credentials) -> EnterpriseBackend {
    let conn = config::connections(&config::parse_ini(ini)).unwrap().remove(0);
    match conn.kind {
        Kind::Oracle(s) => oracle::open(conn.name, s, creds, conn.write),
        Kind::Db2(s) => db2::open(conn.name, s, creds, conn.write),
        Kind::Hana(s) => hana::open(conn.name, s, creds, conn.write),
        _ => unreachable!(),
    }
    .unwrap()
}

pub fn configured(kind: &str, server: &Server, options: &str) -> EnterpriseBackend {
    backend(
        &format!(
            "[test]\ntype={kind}\nhost={}\nschema=app\nuser=reader\ndatabase=SAMPLE\n{options}",
            server.url
        ),
        Credentials {
            token: Some("fixture".into()),
            password: None,
        },
    )
}

pub struct Data(Mutex<Connection>);
pub struct Page {
    pub names: Vec<String>,
    pub types: Vec<String>,
    pub rows: Vec<Vec<Json>>,
}

impl Page {
    pub fn typed(names: &[&str], types: &[&str], rows: Vec<Vec<Json>>) -> Self {
        Self {
            names: names.iter().map(|n| n.to_string()).collect(),
            types: types.iter().map(|t| t.to_string()).collect(),
            rows,
        }
    }
    pub fn one(name: &str, ty: &str, v: Json) -> Self {
        Self::typed(&[name], &[ty], vec![vec![v]])
    }
}

impl Data {
    pub fn new(catalog: &str) -> Self {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("ATTACH ':memory:' AS APP;
            CREATE TABLE APP.people(id INTEGER NOT NULL PRIMARY KEY, org_id INTEGER NOT NULL, payload BLOB);
            INSERT INTO APP.people VALUES(1,3,NULL),(2,3,X'12'),(3,4,NULL);
            CREATE TABLE schemas(n TEXT);
            INSERT INTO schemas VALUES('APP'),('LAB');
            CREATE TABLE rel(s TEXT,t TEXT,k TEXT);
            INSERT INTO rel VALUES('APP','people','T'),('APP','active_people','V'),('APP','we''ird','T'),('LAB','other','T');
            CREATE TABLE col(s TEXT,t TEXT,n TEXT,ty TEXT,nul TEXT,pos INTEGER,pk INTEGER);
            INSERT INTO col VALUES('APP','people','id','INTEGER','N',1,1),('APP','people','org_id','INTEGER','N',2,NULL),
            ('APP','people','payload','BLOB','Y',3,NULL),('APP','active_people','id','INTEGER','Y',1,NULL),
            ('APP','we''ird','mixedCase','VARCHAR','Y',1,NULL);").unwrap();
        db.execute_batch(catalog).unwrap();
        Self(Mutex::new(db))
    }

    pub fn query(&self, sql: &str) -> rusqlite::Result<Page> {
        match sql.trim() {
            "SELECT typed_sample" => {
                return Ok(Page::typed(
                    &["ID", "NAME", "SCORE", "PHOTO", "EMPTY"],
                    &["INTEGER", "VARCHAR", "DOUBLE", "BLOB", "VARCHAR"],
                    vec![vec![json!(1), json!("Ada"), json!(9.5), json!("3q0="), Json::Null]],
                ));
            }
            "SELECT many_rows" | "SELECT exact_five" => {
                return Ok(Page::typed(
                    &["N"],
                    &["INTEGER"],
                    (0..if sql.contains("many_rows") { 8 } else { 5 })
                        .map(|n| vec![json!(n)])
                        .collect(),
                ));
            }
            "SELECT big_cell" => return Ok(Page::one("BODY", "CLOB", json!("x".repeat(16 * 1024 * 1024 + 1)))),
            "SELECT exact_decimal" => return Ok(Page::one("N", "DECIMAL", json!("12345678901234567890.123456789"))),
            _ => (),
        }
        let db = self.0.lock().unwrap();
        let mut stmt = db.prepare(sql)?;
        let names: Vec<_> = stmt.column_names().map(|n| n.to_string()).collect();
        let types = stmt.columns().map(|c| c.decl_type().unwrap_or("").to_owned()).collect();
        let width = names.len();
        let rows = stmt
            .query_map([], |r| {
                (0..width)
                    .map(|i| {
                        Ok(match r.get_ref(i)? {
                            ValueRef::Null => Json::Null,
                            ValueRef::Integer(v) => json!(v),
                            ValueRef::Real(v) => json!(v),
                            ValueRef::Text(s) => json!(std::str::from_utf8(s).unwrap()),
                            ValueRef::Blob(_) => json!("Eg=="),
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Page { names, types, rows })
    }
}
