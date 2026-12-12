//! A test build starts no program of the person's: with
//! GRIDPNT_TEST_STANDINS set, as `.cargo/config.toml` sets it for every
//! test, asking for a token through a cloud CLI fails with a clear error
//! before anything runs (src/host_program.rs).
//!
//! Every test here checks the guard is on before it asks, so a broken
//! setup fails the test instead of running a real `az` or `gcloud`.

use gridpnt::backend::auth_ext;
use gridpnt::backend::cloud_auth::GcpTokenSource;
use gridpnt::backend::databricks::auth::TokenSource;

const REFUSED: &str = "test build: no host program";

/// The guard is on, and names nothing that exists, so no program may start.
fn guarded() {
    let named = std::env::var_os("GRIDPNT_TEST_STANDINS")
        .expect("GRIDPNT_TEST_STANDINS is set for every test (.cargo/config.toml)");
    for entry in std::env::split_paths(&named) {
        assert!(
            !entry.exists(),
            "the default stand-ins are nothing: {}",
            entry.display()
        );
    }
}

#[test]
fn the_guard_is_on_for_every_test() {
    guarded();
}

#[test]
fn gcloud_is_never_started_for_a_google_token() {
    guarded();
    let agent = ureq::Agent::new_with_defaults();
    let error = GcpTokenSource::GcloudCli.fetch_token(&agent).unwrap_err();
    assert!(error.contains(REFUSED) && error.contains("gcloud"), "{error}");
}

#[test]
fn az_is_never_started_for_an_entra_token() {
    guarded();
    let error = auth_ext::az_access_token(&[]).unwrap_err();
    assert!(error.contains(REFUSED) && error.contains("az"), "{error}");
}

#[test]
fn aws_is_never_started_for_a_login_token() {
    guarded();
    let error = auth_ext::aws_rds_auth_token("db.example", 5432, "reader", "PGPASSWORD").unwrap_err();
    assert!(error.contains(REFUSED) && error.contains("aws"), "{error}");
    let error = auth_ext::aws_dsql_auth_token("abc.dsql.us-east-1.on.aws", "admin").unwrap_err();
    assert!(error.contains(REFUSED) && error.contains("aws"), "{error}");
}

#[test]
fn databricks_and_its_azure_fallback_are_never_started() {
    guarded();
    let source = TokenSource::Cli {
        host: "https://adb-1.2.azuredatabricks.net".into(),
        profile: None,
    };
    let error = source.token().unwrap_err();
    assert!(error.contains(REFUSED) && error.contains("databricks"), "{error}");
}
