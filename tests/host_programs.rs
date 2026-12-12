//! A test build starts no program of the person's: with
//! GRIDPNT_TEST_STANDINS set, as `.cargo/config.toml` sets it for every
//! test, asking for a token through a cloud CLI fails with a clear error
//! before anything runs (src/host_program.rs).
//!
//! Every test here checks the guard is on before it asks, so a broken
//! setup fails the test instead of running a real `az` or `gcloud`.

use gridpnt::backend::auth_ext;
use gridpnt::backend::cloud_auth::{self, GcpTokenSource};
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

/// The refusal names the variable, says a debug build run through cargo is
/// confined to stand-ins, and says how to lift that for a manual run.
#[test]
fn the_refusal_names_the_variable_and_how_to_lift_it() {
    guarded();
    let error = auth_ext::az_access_token(&[]).unwrap_err();
    for part in [
        "GRIDPNT_TEST_STANDINS",
        "A debug build run through cargo (cargo run, cargo test) is confined to the stand-ins",
        "unset, or set it in the shell",
    ] {
        assert!(error.contains(part), "{part}: {error}");
    }
    let notes = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/CONTRIBUTING.md")).unwrap();
    let sentence = &error[error.find("A debug build").unwrap()..];
    assert!(notes.contains(sentence), "CONTRIBUTING.md says the same: {sentence}");
}

/// Under the defaults .cargo/config.toml sets, AWS credentials come from
/// nowhere of the person's: the shared files named are absent, and the AWS
/// CLI fallback is refused, so nothing is found.
#[test]
fn aws_credentials_are_found_nowhere_under_the_defaults() {
    guarded();
    for name in ["AWS_SHARED_CREDENTIALS_FILE", "AWS_CONFIG_FILE"] {
        let path = std::env::var_os(name).unwrap_or_else(|| panic!("{name} is set for every test"));
        assert!(!std::path::Path::new(&path).exists(), "{name} names a file that exists");
    }
    for name in [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_PROFILE",
    ] {
        assert!(
            std::env::var(name).unwrap_or_default().is_empty(),
            "{name} is set in the shell that runs the tests; unset it"
        );
    }
    // Never print what came back: on failure it could be a credential.
    match cloud_auth::resolve_aws_from_system(None, Some("us-east-1")) {
        Ok(_) => panic!("AWS credentials were found under the test defaults"),
        Err(error) => assert!(error.contains(REFUSED), "{error}"),
    }
}

/// gridpnt's own folder and home in a test build are the repo's empty test
/// folders, which exist (an empty value would mean the system gave none).
#[test]
fn the_own_folder_and_home_are_empty_test_folders() {
    for name in ["GRIDPNT_TEST_OWN_FOLDER", "GRIDPNT_TEST_OWN_HOME"] {
        let folder = std::env::var_os(name).unwrap_or_else(|| panic!("{name} is set for every test"));
        let entries: Vec<String> = std::fs::read_dir(&folder)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, [".gitkeep"], "{name} holds nothing else");
    }
}
