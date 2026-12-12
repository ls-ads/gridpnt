//! oracle REST and native client integration tests.
#[path = "common/enterprise_checks.rs"]
mod checks;
#[cfg(unix)]
#[path = "common/enterprise_cli.rs"]
mod cli;
#[path = "common/dir.rs"]
mod dir;
#[path = "common/enterprise_mock.rs"]
mod enterprise_mock;
#[path = "common/oracle_mock.rs"]
mod oracle_mock;

use enterprise_mock::{backend, configured};
use gridpnt::backend::enterprise::Credentials;
use gridpnt::backend::{Backend, RowLimit};
use gridpnt::exec;

#[test]
fn catalog_keys_pins_guarded_writes_and_types() {
    let server = oracle_mock::start();
    checks::catalog(
        "oracle",
        &server,
        &[
            "CLOB",
            "NCLOB",
            "BLOB",
            "BFILE",
            "LONG",
            "XMLTYPE",
            "MDSYS.SDO_GEOMETRY",
            "JSON",
        ],
    );
}

#[test]
fn mcp_profiles_and_scrubs_errors_and_lsp_completes() {
    checks::mcp_lsp("oracle", &oracle_mock::start());
}

/// Oracle has no `LIMIT`, so the `Y` key's query fetches the first rows.
#[test]
fn the_y_key_skeleton_fetches_the_first_rows() {
    checks::skeleton("oracle", &oracle_mock::start(), RowLimit::FetchFirst);
}

#[cfg(unix)]
#[test]
fn native_client_stdin_results_and_process_tree() {
    cli::check("oracle", false);
}

#[test]
fn missing_client_has_an_install_hint() {
    let ini = "[test]\ntype=oracle\nuser=reader\nconnect=service\nsqlcl_path=gridpnt-missing-vendor-client";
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
fn ords_basic_auth_alias_metadata_has_more_and_request_limit() {
    let server = oracle_mock::start();
    let ini = format!("[test]\ntype=oracle\nhost={}/custom/_/sql\nuser=reader", server.url);
    let mut db = backend(
        &ini,
        Credentials {
            password: Some("fixture".into()),
            token: None,
        },
    );
    let limits = gridpnt::backend::Limits {
        row_cap: 1,
        ..exec::LIMITS
    };
    let rs = db.query("SELECT server_limit", &limits).unwrap();
    assert!(rs.truncated);
    assert_eq!(rs.rows[0][0], gridpnt::backend::Value::Integer(1));
    let req = server.requests.lock().unwrap()[0].clone();
    assert_eq!(req.path, "/custom/_/sql");
    assert_eq!(req.auth, "Basic cmVhZGVyOmZpeHR1cmU=");
    assert_eq!(req.body["limit"], 2);
    assert_eq!(
        req.body["statementText"],
        "SET TRANSACTION READ ONLY;\nSELECT server_limit;\nROLLBACK;"
    );
    let mut db = configured("oracle", &server, "");
    assert!(db.query("SELECT big_cell", &limits).unwrap().truncated);
    let logs = server.requests.lock().unwrap();
    assert_eq!(logs[1].auth, "Bearer fixture");
    assert_eq!(logs[1].path, "/ords/app/_/sql");
}

#[test]
fn binary_borrows_environment_credentials_and_keeps_mcp_read_only() {
    checks::binary("oracle", &oracle_mock::start());
}

/// One connection's credential never reaches another connection's child
/// process (IFACE-023).
#[cfg(unix)]
#[test]
fn a_child_never_gets_another_connections_credential() {
    cli::each_child_gets_only_its_own_credential("oracle", false);
}
