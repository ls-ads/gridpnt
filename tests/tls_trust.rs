//! Every wire client that speaks TLS reaches a TLS server through the
//! connection's own CA file and TLS server name. (DB-039, DB-020)
//!
//! Each plain mock sits behind a TLS front whose certificate a test CA
//! signed for `db.internal.test` only. The client connects to 127.0.0.1,
//! so it gets through only with `ssl_ca` naming that CA and
//! `tls_server_name` naming that host; without either it is refused before
//! any credential or query is sent.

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
#[path = "common/tls_front.rs"]
mod tls_front;

use gridpnt::backend::Backend;
use gridpnt::backend::cassandra::Cassandra;
use gridpnt::backend::mongodb::MongoDb;
use gridpnt::backend::mssql::Mssql;
use gridpnt::backend::mysql::Mysql;
use gridpnt::backend::postgres::Postgres;
use gridpnt::backend::redis::Redis;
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

/// A refusal that names the certificate, the server name or TLS.
fn assert_tls_refusal(error: &str) {
    let lower = error.to_ascii_lowercase();
    assert!(
        lower.contains("certificate") || lower.contains("tls") || lower.contains("name"),
        "expected a TLS refusal, got: {error}"
    );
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
    for tls in [wrong_name(), os_store()] {
        let error = Postgres::connect("pg-tls".into(), &postgres(front.port, tls))
            .err()
            .unwrap();
        assert_tls_refusal(&error);
    }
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
    for tls in [wrong_name(), os_store()] {
        let error = Mysql::connect_with_password("my-tls".into(), &mysql(front.port, tls), Some("pw".into()))
            .err()
            .unwrap();
        assert_tls_refusal(&error);
    }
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
    for tls in [wrong_name(), os_store()] {
        let error = Mssql::connect_with_password("ms-tls".into(), &mssql(front.port, tls), "ms-secret".into())
            .err()
            .unwrap();
        assert_tls_refusal(&error);
    }
}

#[test]
fn mongodb_connects_through_ca_file_and_server_name() {
    let server = mongodb_mock::FakeMongo::start();
    let front = TlsFront::start(server.port, Preamble::None);
    let settings = |tls: TlsTrust| config::MongoDb {
        seeds: vec![("127.0.0.1".into(), front.port)],
        sslmode: Some(SslMode::Require),
        tls,
        ..server.settings()
    };
    let mut mongo = MongoDb::from_config("mongo-tls".into(), &settings(trusted())).unwrap();
    exec::run(&mut mongo, "db.health.find({})").unwrap();
    for tls in [wrong_name(), os_store()] {
        let refused = MongoDb::from_config("mongo-tls".into(), &settings(tls))
            .and_then(|mut m| exec::run(&mut m, "db.health.find({})").map(|_| ()));
        assert_tls_refusal(&refused.unwrap_err());
    }
}

#[test]
fn redis_connects_through_ca_file_and_server_name() {
    let server = redis_mock::FakeRedis::start();
    let front = TlsFront::start(server.port, Preamble::None);
    let settings = |tls: TlsTrust| config::Redis {
        port: front.port,
        sslmode: Some(SslMode::Require),
        tls,
        ..server.settings()
    };
    let mut redis = Redis::from_config("redis-tls".into(), &settings(trusted()));
    exec::run(&mut redis, "PING").unwrap();
    for tls in [wrong_name(), os_store()] {
        let mut refused = Redis::from_config("redis-tls".into(), &settings(tls));
        assert_tls_refusal(&exec::run(&mut refused, "PING").unwrap_err());
    }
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
    for tls in [wrong_name(), os_store()] {
        let refused = Cassandra::from_config("cql-tls".into(), &cassandra(front.port, tls))
            .and_then(|mut c| exec::run(&mut c, "SELECT 1").map(|_| ()));
        assert_tls_refusal(&refused.unwrap_err());
    }
}
