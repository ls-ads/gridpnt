//! hana REST and native client integration tests.
#[path = "common/enterprise_checks.rs"]
mod checks;
#[cfg(unix)]
#[path = "common/enterprise_cli.rs"]
mod cli;
#[path = "common/dir.rs"]
mod dir;
#[path = "common/enterprise_mock.rs"]
mod enterprise_mock;
#[path = "common/hana_mock.rs"]
mod hana_mock;

use enterprise_mock::{backend, configured};
use gridpnt::backend::enterprise::Credentials;
use gridpnt::backend::{Backend, RowLimit};
use gridpnt::exec;

#[test]
fn catalog_keys_pins_guarded_writes_and_types() {
    let server = hana_mock::start();
    checks::catalog(
        "hana",
        &server,
        &[
            "CLOB",
            "NCLOB",
            "BLOB",
            "TEXT",
            "BINTEXT",
            "ST_GEOMETRY",
            "ST_POINT",
            "REAL_VECTOR",
            "HALF_VECTOR",
        ],
    );
}

#[test]
fn mcp_profiles_and_scrubs_errors_and_lsp_completes() {
    checks::mcp_lsp("hana", &hana_mock::start());
}

/// SAP HANA takes `LIMIT`, unlike the other enterprise databases.
#[test]
fn the_y_key_skeleton_keeps_limit() {
    checks::skeleton("hana", &hana_mock::start(), RowLimit::Limit);
}

#[cfg(unix)]
#[test]
fn native_client_stdin_results_and_process_tree() {
    cli::check("hana", false);
}

#[test]
fn missing_client_has_an_install_hint() {
    let ini = "[test]\ntype=hana\nuser=reader\nuserstore_key=REPORT\nhdbsql_path=gridpnt-missing-vendor-client";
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

#[test]
fn explicit_path_basic_auth_and_paged_exact_cap() {
    let server = hana_mock::start();
    let mut db = backend(
        &format!("[test]\ntype=saphana\nhost={}/tenant/sql\nuser=reader", server.url),
        Credentials {
            password: Some("fixture".into()),
            token: None,
        },
    );
    let one = gridpnt::backend::Limits {
        row_cap: 1,
        ..exec::LIMITS
    };
    let rs = db.query("SELECT empty_page", &one).unwrap();
    assert_eq!(rs.rows.len(), 1);
    assert!(!rs.truncated);
    assert!(db.query("SELECT another_page", &one).unwrap().truncated);
    assert!(
        db.query("SELECT cross_origin", &one)
            .unwrap_err()
            .contains("cross-origin")
    );
    let logs = server.requests.lock().unwrap();
    assert_eq!(logs[0].path, "/tenant/sql");
    assert_eq!(logs[0].body["readOnly"], true);
    assert!(logs.iter().all(|r| r.auth == "Basic cmVhZGVyOmZpeHR1cmU="));
}

#[test]
fn byte_cap_and_timeout_deletes_an_async_statement() {
    let server = hana_mock::start();
    let mut db = configured("hana", &server, "");
    let rs = db.query("SELECT big_cell", &exec::LIMITS).unwrap();
    assert!(rs.truncated && rs.rows.is_empty());
    let limits = gridpnt::backend::Limits {
        timeout: std::time::Duration::from_millis(180),
        ..exec::LIMITS
    };
    assert!(
        db.query("SELECT slow_query", &limits)
            .unwrap_err()
            .starts_with("timed out")
    );
    server.wait_for(|r| r.method == "DELETE" && r.path == "/jobs/busy" && r.auth == "Bearer fixture");
    assert!(db.query("SELECT 1", &exec::LIMITS).is_ok());
}

#[test]
fn binary_borrows_environment_credentials_and_keeps_mcp_read_only() {
    checks::binary("hana", &hana_mock::start());
}

/// One connection's credential never reaches another connection's child
/// process (IFACE-023).
#[cfg(unix)]
#[test]
fn a_child_never_gets_another_connections_credential() {
    cli::each_child_gets_only_its_own_credential("hana", false);
}
