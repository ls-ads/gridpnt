//! db2 REST and native client integration tests.
#[path = "common/enterprise_checks.rs"]
mod checks;
#[cfg(unix)]
#[path = "common/enterprise_cli.rs"]
mod cli;
#[path = "common/db2_mock.rs"]
mod db2_mock;
#[path = "common/dir.rs"]
mod dir;
#[path = "common/enterprise_mock.rs"]
mod enterprise_mock;

use enterprise_mock::{backend, configured};
use gridpnt::backend::enterprise::Credentials;
use gridpnt::backend::{Backend, RowLimit};
use gridpnt::exec;

#[test]
fn catalog_keys_pins_guarded_writes_and_types() {
    let server = db2_mock::start();
    checks::catalog(
        "db2",
        &server,
        &["CLOB", "DBCLOB", "BLOB", "XML", "LONG VARCHAR", "LONG VARGRAPHIC"],
    );
}

#[test]
fn mcp_profiles_and_scrubs_errors_and_lsp_completes() {
    checks::mcp_lsp("db2", &db2_mock::start());
}

/// Db2 reads the first rows with the SQL standard's `FETCH FIRST`, which
/// every Db2 accepts.
#[test]
fn the_y_key_skeleton_fetches_the_first_rows() {
    checks::skeleton("db2", &db2_mock::start(), RowLimit::FetchFirst);
}

#[cfg(unix)]
#[test]
fn native_client_stdin_results_and_process_tree() {
    cli::check("db2", false);
}

#[test]
fn missing_client_has_an_install_hint() {
    let ini = "[test]\ntype=db2\nuser=reader\ncli=db2\ndatabase=SAMPLE\ncli_path=gridpnt-missing-vendor-client";
    // A test build may start only this, which is nowhere: the client is
    // missing, as on a machine without it (src/host_program.rs).
    gridpnt::host_program::allow_for_tests(
        std::env::temp_dir()
            .join("gridpnt-nowhere")
            .join("gridpnt-missing-vendor-client"),
    );
    let mut db = backend(
        ini,
        Credentials {
            password: Some("fixture".into()),
            token: None,
        },
    );
    assert!(
        db.query("SELECT 1", &exec::LIMITS)
            .unwrap_err()
            .contains("install it on PATH")
    );
}

#[cfg(unix)]
#[test]
fn classic_clp_alias_stdin_results_and_process_tree() {
    cli::check("db2", true);
}

#[test]
fn password_login_refreshes_once_on_status_without_resubmitting() {
    let server = db2_mock::start();
    let ini = format!(
        "[test]\ntype=db2\nhost={}\nuser=reader\ndatabase=SAMPLE\ndb_host=db.internal\ndb_port=50001",
        server.url
    );
    let mut db = backend(
        &ini,
        Credentials {
            password: Some("fixture".into()),
            token: None,
        },
    );
    db.query("SELECT refresh_token", &exec::LIMITS).unwrap();
    db.query("SELECT inline_result", &exec::LIMITS).unwrap();
    {
        let logs = server.requests.lock().unwrap();
        assert_eq!(logs.iter().filter(|r| r.path == "/v1/auth").count(), 2);
        assert_eq!(
            logs[0].body,
            serde_json::json!({"dbParms":{"dbHost":"db.internal","dbName":"SAMPLE","dbPort":50001,"isSSLConnection":true,"username":"reader","password":"fixture"},"expiryTime":"2h"})
        );
        assert_eq!(
            logs.iter()
                .filter(|r| r.body["sqlStatement"] == "SELECT refresh_token")
                .count(),
            1
        );
        assert_eq!(
            logs[1].body,
            serde_json::json!({"sqlStatement":"SELECT refresh_token","isQuery":true,"sync":false})
        );
        assert_eq!(logs.last().unwrap().auth, "Bearer issued-1");
    }
    assert!(
        db.query("SELECT expired", &exec::LIMITS)
            .unwrap_err()
            .starts_with("[Db2 SQL-30082]")
    );
    assert_eq!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.path == "/v1/auth")
            .count(),
        3
    );
}

#[test]
fn direct_bearer_byte_cap_stop_on_timeout_and_late_submission_cancel() {
    use std::{thread, time::Duration};
    let server = db2_mock::start();
    let mut db = configured("db2", &server, "");
    let rs = db.query("SELECT big_cell", &exec::LIMITS).unwrap();
    assert!(rs.truncated && rs.rows.is_empty());
    let short = gridpnt::backend::Limits {
        timeout: Duration::from_millis(160),
        ..exec::LIMITS
    };
    assert!(
        db.query("SELECT slow_query", &short)
            .unwrap_err()
            .starts_with("timed out")
    );
    server.wait_for(|r| r.path == "/v1/services/stop/j1");
    let cancel = db.canceller();
    thread::scope(|s| {
        s.spawn(|| {
            server.wait_for(|r| r.body["sqlStatement"] == "SELECT late_id");
            cancel();
        });
        assert_eq!(db.query("SELECT late_id", &exec::LIMITS).unwrap_err(), "cancelled");
    });
    db.query("SELECT inline_result", &exec::LIMITS).unwrap();
    server.wait_for(|r| r.method == "POST" && r.path == "/v1/services/stop/j2");
    assert!(
        db.query(
            "SELECT late_id",
            &gridpnt::backend::Limits {
                timeout: Duration::from_millis(90),
                ..exec::LIMITS
            }
        )
        .unwrap_err()
        .starts_with("timed out")
    );
    server.wait_for(|r| r.method == "POST" && r.path == "/v1/services/stop/j3");
    assert!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.auth == "Bearer fixture")
    );
}

#[test]
fn binary_borrows_environment_credentials_and_keeps_mcp_read_only() {
    checks::binary("db2", &db2_mock::start());
}

/// One connection's credential never reaches another connection's child
/// process, through either Db2 client (IFACE-023).
#[cfg(unix)]
#[test]
fn a_child_never_gets_another_connections_credential() {
    cli::each_child_gets_only_its_own_credential("db2", false);
    cli::each_child_gets_only_its_own_credential("db2", true);
}
