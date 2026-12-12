//! Every client that speaks TLS, over a database's own protocol or over
//! HTTPS, reaches a TLS server through the connection's own CA file and TLS
//! server name. (DB-039, DB-020)
//!
//! Each plain mock sits behind a TLS front whose certificate a test CA
//! signed for `db.internal.test` only. The client connects to 127.0.0.1,
//! so it gets through only with `ssl_ca` naming that CA and
//! `tls_server_name` naming that host; without either it is refused before
//! any credential or query is sent.

#[path = "common/clickhouse_mock.rs"]
mod clickhouse_mock;
#[path = "common/cql_mock.rs"]
mod cql_mock;
#[path = "common/mongodb_mock.rs"]
mod mongodb_mock;
#[path = "common/mssql_mock.rs"]
mod mssql_mock;
#[path = "common/mysql_mock.rs"]
mod mysql_mock;
#[path = "common/pg_mock.rs"]
mod pg_mock;
#[path = "common/redis_mock.rs"]
mod redis_mock;
#[path = "common/search_mock.rs"]
mod search_mock;
#[path = "common/tls_front.rs"]
mod tls_front;
#[path = "common/trino_mock.rs"]
mod trino_mock;

use gridpnt::backend::Backend;
use gridpnt::backend::cassandra::Cassandra;
use gridpnt::backend::clickhouse::{self, ClickHouse};
use gridpnt::backend::mongodb::MongoDb;
use gridpnt::backend::mssql::Mssql;
use gridpnt::backend::mysql::Mysql;
use gridpnt::backend::postgres::Postgres;
use gridpnt::backend::redis::Redis;
use gridpnt::backend::search::{self, Search};
use gridpnt::backend::tls::{self, Refusal};
use gridpnt::backend::trino::{self, Trino};
use gridpnt::config::{self, SslMode, TlsTrust};
use gridpnt::exec;
use tls_front::{Preamble, SERVER_NAME, TlsFront};

/// Trust only the test CA, and expect its name.
fn trusted() -> TlsTrust {
    TlsTrust {
        ca_file: Some(tls_front::ca_file()),
        server_name: Some(SERVER_NAME.into()),
    }
}

/// The test CA, but the certificate checked against 127.0.0.1.
fn wrong_name() -> TlsTrust {
    TlsTrust {
        ca_file: Some(tls_front::ca_file()),
        server_name: None,
    }
}

/// The right name, but only the OS trust store, which never saw the test CA.
fn os_store() -> TlsTrust {
    TlsTrust {
        ca_file: None,
        server_name: Some(SERVER_NAME.into()),
    }
}

/// The two ways each client must be refused, with the reason each must
/// give: the test CA checked against 127.0.0.1 is the wrong name, and the
/// OS trust store alone never saw the test CA.
fn refusals() -> [(TlsTrust, Refusal); 2] {
    [
        (wrong_name(), Refusal::NameMismatch),
        (os_store(), Refusal::UnknownIssuer),
    ]
}

/// Each refusal, against a TLS front of its own before the mock on
/// `backend_port`: `attempt` connects to the front's port with the trust
/// given and returns the error. The error must name the certificate and
/// its reason, as the interfaces read it (`tls::certificate_refusal`), the
/// client must have connected once, with no retry, and nothing it sent
/// after the handshake may have reached the mock.
fn assert_refused(backend_port: u16, preamble: Preamble, attempt: impl Fn(u16, TlsTrust) -> String) {
    for (tls, reason) in refusals() {
        let front = TlsFront::start(backend_port, preamble);
        let error = attempt(front.port, tls);
        let given = tls::certificate_refusal(&error);
        // macOS's verifier reports a CA it has never seen as untrusted
        // without saying the issuer is unknown, so there either reason is
        // the honest one; every other reason, and everywhere else, is exact.
        let accepted = given == Some(reason)
            || (cfg!(target_os = "macos") && reason == Refusal::UnknownIssuer && given == Some(Refusal::Untrusted));
        assert!(
            accepted,
            "expected `certificate refused: {}`, got: {error}",
            reason.words()
        );
        assert!(error.contains(&given.unwrap().message()), "{error}");
        assert_eq!(front.accepted(), 1, "one connection, no retry: {error}");
        assert_eq!(front.relayed(), 0, "bytes reached the server after a refused handshake");
    }
}

fn postgres(port: u16, tls: TlsTrust) -> config::Postgres {
    config::Postgres {
        host: "127.0.0.1".into(),
        port,
        database: "app".into(),
        user: Some("alice".into()),
        sslmode: Some(SslMode::Require),
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls,
        auth: config::PostgresAuth::Standard,
        spn: None,
        pins: Vec::new(),
    }
}

#[test]
fn postgres_connects_through_ca_file_and_server_name() {
    let server = pg_mock::FakePg::start(pg_mock::AuthMode::Trust, "");
    let front = TlsFront::start(server.port, Preamble::Postgres);
    let mut pg = Postgres::connect("pg-tls".into(), &postgres(front.port, trusted())).unwrap();
    exec::run(&mut pg, "SELECT 1").unwrap();
    assert_refused(server.port, Preamble::Postgres, |port, tls| {
        Postgres::connect("pg-tls".into(), &postgres(port, tls)).err().unwrap()
    });
}

fn mysql(port: u16, tls: TlsTrust) -> config::Mysql {
    config::Mysql {
        host: "127.0.0.1".into(),
        port,
        database: Some("app".into()),
        user: Some("readonly".into()),
        auth: config::MysqlAuth::Standard,
        sslmode: Some(SslMode::Require),
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls,
        pins: Vec::new(),
    }
}

#[test]
fn mysql_connects_through_ca_file_and_server_name() {
    let server = mysql_mock::FakeMysql::start("pw");
    let front = TlsFront::start(server.port, Preamble::Mysql);
    let mut my =
        Mysql::connect_with_password("my-tls".into(), &mysql(front.port, trusted()), Some("pw".into())).unwrap();
    exec::run(&mut my, "SELECT 1").unwrap();
    assert_refused(server.port, Preamble::Mysql, |port, tls| {
        Mysql::connect_with_password("my-tls".into(), &mysql(port, tls), Some("pw".into()))
            .err()
            .unwrap()
    });
}

fn mssql(port: u16, tls: TlsTrust) -> config::Mssql {
    config::Mssql {
        host: "127.0.0.1".into(),
        port,
        database: "app".into(),
        user: Some("readonly".into()),
        auth: config::MssqlAuth::Sql,
        spn: None,
        sslmode: Some(SslMode::Require),
        trust_server_certificate: false,
        tls,
        pins: Vec::new(),
        entra_resource: None,
    }
}

#[test]
fn mssql_connects_through_ca_file_and_server_name() {
    let server = mssql_mock::FakeMssql::start("ms-secret");
    let front = TlsFront::start(server.port, Preamble::Mssql);
    let mut ms =
        Mssql::connect_with_password("ms-tls".into(), &mssql(front.port, trusted()), "ms-secret".into()).unwrap();
    exec::run(&mut ms, "SELECT 1").unwrap();
    assert_refused(server.port, Preamble::Mssql, |port, tls| {
        Mssql::connect_with_password("ms-tls".into(), &mssql(port, tls), "ms-secret".into())
            .err()
            .unwrap()
    });
}

#[test]
fn mongodb_connects_through_ca_file_and_server_name() {
    let server = mongodb_mock::FakeMongo::start();
    let front = TlsFront::start(server.port, Preamble::None);
    let settings = |port: u16, tls: TlsTrust| config::MongoDb {
        seeds: vec![("127.0.0.1".into(), port)],
        sslmode: Some(SslMode::Require),
        tls,
        ..server.settings()
    };
    let mut mongo = MongoDb::from_config("mongo-tls".into(), &settings(front.port, trusted())).unwrap();
    exec::run(&mut mongo, "db.health.find({})").unwrap();
    assert_refused(server.port, Preamble::None, |port, tls| {
        MongoDb::from_config("mongo-tls".into(), &settings(port, tls))
            .and_then(|mut m| exec::run(&mut m, "db.health.find({})").map(|_| ()))
            .unwrap_err()
    });
}

#[test]
fn redis_connects_through_ca_file_and_server_name() {
    let server = redis_mock::FakeRedis::start();
    let front = TlsFront::start(server.port, Preamble::None);
    let settings = |port: u16, tls: TlsTrust| config::Redis {
        port,
        sslmode: Some(SslMode::Require),
        tls,
        ..server.settings()
    };
    let mut redis = Redis::from_config("redis-tls".into(), &settings(front.port, trusted()));
    exec::run(&mut redis, "PING").unwrap();
    assert_refused(server.port, Preamble::None, |port, tls| {
        let mut refused = Redis::from_config("redis-tls".into(), &settings(port, tls));
        exec::run(&mut refused, "PING").unwrap_err()
    });
}

fn cassandra(port: u16, tls: TlsTrust) -> config::Cassandra {
    config::Cassandra {
        flavor: config::CqlFlavor::Cassandra,
        host: "127.0.0.1".into(),
        port,
        user: None,
        keyspace: None,
        sslmode: Some(SslMode::Require),
        trust_server_certificate: false,
        tls,
        pins: Vec::new(),
        aws: None,
    }
}

// DB-020 as well: a CQL session runs over TLS, and a certificate the
// connection does not trust is refused.
#[test]
fn cassandra_connects_through_ca_file_and_server_name() {
    let server = cql_mock::FakeCql::start();
    let front = TlsFront::start(server.port, Preamble::None);
    let mut cql = Cassandra::from_config("cql-tls".into(), &cassandra(front.port, trusted())).unwrap();
    exec::run(&mut cql, "SELECT 1").unwrap();
    let keyspaces: Vec<String> = cql.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(keyspaces, ["sales", "shop"]);
    assert_refused(server.port, Preamble::None, |port, tls| {
        Cassandra::from_config("cql-tls".into(), &cassandra(port, tls))
            .and_then(|mut c| exec::run(&mut c, "SELECT 1").map(|_| ()))
            .unwrap_err()
    });
}

/// The port of a mock's `http://127.0.0.1:PORT` URL.
fn port_of(url: &str) -> u16 {
    url.rsplit(':').next().unwrap().trim_end_matches('/').parse().unwrap()
}

/// An HTTP backend reaches its mock through the TLS front with the test CA
/// and name, and is refused with the wrong name or with the OS store alone
/// as `assert_refused` requires, the mock seeing no request: `open` builds
/// the backend for a base URL and trust, and `seen` counts the requests the
/// mock answered. Listing the top of the catalog is the call made.
fn http_backend_trusts_only_its_ca_and_name<B: Backend>(
    open: impl Fn(String, TlsTrust) -> B,
    seen: impl Fn() -> usize,
    backend_url: &str,
    behind: impl Fn(&str),
) {
    let backend_port = port_of(backend_url);
    let front = TlsFront::start(backend_port, Preamble::None);
    // A server that names its own URL in replies is told the front's.
    behind(&format!("https://127.0.0.1:{}", front.port));
    let mut trusting = open(format!("https://127.0.0.1:{}", front.port), trusted());
    assert!(!trusting.children(&[]).unwrap().is_empty());
    let before = seen();
    assert!(before > 0);
    assert_refused(backend_port, Preamble::None, |port, tls| {
        let mut refused = open(format!("https://127.0.0.1:{port}"), tls);
        refused.children(&[]).unwrap_err()
    });
    assert_eq!(seen(), before, "a refused connection sent a request");
}

#[test]
fn clickhouse_connects_through_ca_file_and_server_name() {
    let server = clickhouse_mock::FakeClickHouse::start();
    http_backend_trusts_only_its_ca_and_name(
        |base_url, tls| {
            let creds = clickhouse::Credentials {
                base_url,
                user: "analyst".into(),
                password: Some("ch-test-key".into()),
                database: Some("analytics".into()),
                trust_server_certificate: false,
                tls,
            };
            ClickHouse::new("ch-tls".into(), creds, &[])
        },
        || server.requests.lock().unwrap().len(),
        &server.url,
        |_| {},
    );
}

#[test]
fn trino_connects_through_ca_file_and_server_name() {
    let server = trino_mock::FakeTrino::start();
    http_backend_trusts_only_its_ca_and_name(
        |base_url, tls| {
            let creds = trino::Credentials {
                base_url,
                user: "analyst".into(),
                auth: trino::Auth::None,
                catalog: Some("iceberg".into()),
                schema: Some("public".into()),
                role: None,
                dialect: trino::HeaderDialect::Trino,
                trust_server_certificate: false,
                tls,
            };
            Trino::new("trino-tls".into(), creds, &[])
        },
        || server.requests.lock().unwrap().len(),
        &server.url,
        |url| server.set_public_url(url),
    );
}

#[test]
fn elasticsearch_connects_through_ca_file_and_server_name() {
    let server = search_mock::FakeSearch::start();
    http_backend_trusts_only_its_ca_and_name(
        |base_url, tls| {
            let creds = search::Credentials {
                engine: config::SearchEngine::Elasticsearch,
                base_url,
                auth: search::Auth::None,
                trust_server_certificate: false,
                tls,
            };
            Search::new("es-tls".into(), creds, &[])
        },
        || server.requests().len(),
        &server.url,
        |_| {},
    );
}
