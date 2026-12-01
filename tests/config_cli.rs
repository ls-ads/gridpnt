//! End-to-end tests for `gridpnt config` (interactive wizard, flags, list, show,
//! remove, check, comment preservation, and secret-flag refusal).

#[path = "common/dir.rs"]
mod dir;

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use dir::Dir;
use gridpnt::config_cli::run_with_io;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn call(cfg: PathBuf, argv: &[&str], stdin_text: &str) -> Result<String, String> {
    let mut input = Cursor::new(stdin_text.as_bytes());
    let mut out = Vec::new();
    run_with_io(&args(argv), Some(cfg), &mut input, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn flag_mode_adds_lists_shows_overwrites_checks_and_removes_connections() {
    let dir = Dir::new("cfg-cli-flags");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");

    // Seed a hand-written comment to ensure `config add` preserves it verbatim.
    fs::write(&cfg, "# hand-written header\n").unwrap();

    let out = call(
        cfg.clone(),
        &[
            "add",
            "sf_free",
            "--type",
            "snowflake",
            "--account",
            "myorg-free",
            "--warehouse",
            "COMPUTE_WH",
            "--pin",
            "SNOWFLAKE_SAMPLE_DATA.TPCH_SF1",
            "--env",
            "dev",
        ],
        "",
    )
    .unwrap();
    assert!(out.contains("Saved [sf_free]"), "{out}");
    assert!(out.contains("Open with: gridpnt sf_free"), "{out}");
    assert!(out.contains("Auth hint:"), "{out}");

    // Duplicate without --force fails cleanly and leaves file untouched.
    let err = call(
        cfg.clone(),
        &["add", "sf_free", "--type", "sqlite", "--path", "/tmp/x.db"],
        "",
    )
    .unwrap_err();
    assert!(err.contains("already exists"), "{err}");

    // Plaintext secret flags are refused before touching disk (SAFE-009).
    for flag in ["--password", "--token", "--private-key", "--client-secret"] {
        let err = call(
            cfg.clone(),
            &["add", "bad", "--type", "snowflake", "--account", "a", flag, "secret"],
            "",
        )
        .unwrap_err();
        assert!(err.contains("never stores secrets"), "{flag}: {err}");
    }

    // Add a second connection and list/show/check.
    call(
        cfg.clone(),
        &[
            "add",
            "pg_local",
            "--type",
            "postgres",
            "--host",
            "127.0.0.1",
            "--database",
            "app",
            "--write",
            "on",
        ],
        "",
    )
    .unwrap();

    let listed = call(cfg.clone(), &["list"], "").unwrap();
    assert!(
        listed.contains("sf_free") && listed.contains("snowflake") && listed.contains("env=dev"),
        "{listed}"
    );
    assert!(listed.contains("pg_local") && listed.contains("write=on"), "{listed}");

    let shown = call(cfg.clone(), &["show", "sf_free"], "").unwrap();
    assert!(
        shown.contains("[sf_free]") && shown.contains("account = myorg-free"),
        "{shown}"
    );

    let checked = call(cfg.clone(), &["check"], "").unwrap();
    assert!(
        checked.contains("OK:") && checked.contains("2 connections"),
        "{checked}"
    );

    // Overwrite with --force preserves comments and other sections.
    call(
        cfg.clone(),
        &[
            "add",
            "sf_free",
            "--type",
            "snowflake",
            "--profile",
            "sf_free",
            "--force",
        ],
        "",
    )
    .unwrap();
    let disk = fs::read_to_string(&cfg).unwrap();
    assert!(disk.contains("# hand-written header"), "{disk}");
    assert!(disk.contains("profile = sf_free"), "{disk}");
    assert!(!disk.contains("account = myorg-free"), "{disk}");
    assert!(disk.contains("[pg_local]"), "{disk}");

    // Remove leaves the other section intact.
    let removed = call(cfg.clone(), &["remove", "sf_free"], "").unwrap();
    assert!(removed.contains("Removed [sf_free]"), "{removed}");
    let disk = fs::read_to_string(&cfg).unwrap();
    assert!(!disk.contains("[sf_free]") && disk.contains("[pg_local]"), "{disk}");

    // Invalid colors.ini in the same config directory is caught by `config check`.
    fs::write(dir.0.join("colors.ini"), "theme = nonexistent-theme\n").unwrap();
    let err = call(cfg, &["check"], "").unwrap_err();
    assert!(err.contains("colors.ini"), "{err}");
}

#[test]
fn interactive_wizard_creates_snowflake_keypair_and_postgres_connections() {
    let dir = Dir::new("cfg-cli-wizard");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");

    // Interactive Snowflake key-pair setup:
    // name -> type (2 = snowflake) -> profile (empty) -> account -> user -> warehouse ->
    // role (empty) -> database (empty) -> schema (empty) -> auth (keypair) ->
    // private_key_file -> pin -> env -> write (off) -> agent_privacy (on)
    let answers = concat!(
        "sf_kp\n",
        "2\n",
        "\n",
        "myorg-free\n",
        "andrew\n",
        "COMPUTE_WH\n",
        "\n",
        "\n",
        "\n",
        "keypair\n",
        "~/.snowflake/sf_kp.p8\n",
        "SNOWFLAKE_SAMPLE_DATA.TPCH_SF1\n",
        "dev\n",
        "\n",
        "\n",
    );
    let out = call(cfg.clone(), &["add"], answers).unwrap();
    assert!(out.contains("Saved [sf_kp]"), "{out}");
    assert!(out.contains("RSA_PUBLIC_KEY"), "{out}");

    // Interactive overwrite cancellation leaves file unchanged.
    let cancel_err = call(cfg.clone(), &["add", "sf_kp"], "n\n").unwrap_err();
    assert_eq!(cancel_err, "cancelled");

    // Verify the saved file passes `config check`.
    let ok = call(cfg, &["check"], "").unwrap();
    assert!(ok.contains("1 connection"), "{ok}");
}

#[test]
fn binary_subcommand_honours_xdg_config_home_and_appdata() {
    let dir = Dir::new("cfg-cli-bin");
    fs::create_dir_all(&dir.0).unwrap();

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_gridpnt"))
            .args(args)
            .env("XDG_CONFIG_HOME", &dir.0)
            .env("APPDATA", &dir.0)
            .output()
            .unwrap()
    };

    let p = run(&["config", "path"]);
    assert!(p.status.success(), "{}", String::from_utf8_lossy(&p.stderr));
    let path_str = String::from_utf8(p.stdout).unwrap();
    assert!(path_str.trim().ends_with("connections.ini"), "{path_str}");

    let add = run(&[
        "config",
        "add",
        "demo",
        "--type",
        "duckdb",
        "--path",
        "/tmp/sales.parquet",
    ]);
    assert!(add.status.success(), "{}", String::from_utf8_lossy(&add.stderr));

    let check = run(&["config", "check"]);
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
    assert!(String::from_utf8_lossy(&check.stdout).contains("1 connection"));
}

#[test]
fn rejects_ini_injection_bad_names_secret_flags_and_malformed_ini() {
    let dir = Dir::new("cfg-cli-hardening");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");

    // Newline / CR / NUL in flag values must never inject extra INI keys or sections.
    for val in ["org-acct\nwrite = on", "org-acct\rwrite = on", "org-acct\0bad"] {
        let err = call(
            cfg.clone(),
            &["add", "inj", "--type", "snowflake", "--account", val],
            "",
        )
        .unwrap_err();
        assert!(err.contains("line breaks"), "{val:?}: {err}");
        assert!(!cfg.exists());
    }

    // Invalid connection names (including `#` and `;`).
    for bad in ["", "has space", "a[b", "a]b", "a=b", "a#b", "a;b", "a\nb"] {
        let err = call(
            cfg.clone(),
            &["add", bad, "--type", "snowflake", "--account", "org-acct"],
            "",
        )
        .unwrap_err();
        assert!(!err.is_empty());
    }

    // Extended plaintext secret flags are explicitly refused.
    for flag in ["--secret", "--passphrase", "--pat", "--private-key-passphrase"] {
        let err = call(
            cfg.clone(),
            &["add", "sec", "--type", "snowflake", "--account", "a", flag, "x"],
            "",
        )
        .unwrap_err();
        assert!(err.contains("never stores secrets"), "{flag}: {err}");
    }

    // Malformed INI lines (unclosed `[section`, key before section, stray text) fail `config check`.
    for bad_ini in [
        "[broken_section\ntype = sqlite\npath = /tmp/a.db\n",
        "type = sqlite\n[s1]\npath = /tmp/a.db\n",
        "[s1]\ntype = sqlite\npath = /tmp/a.db\nstray_line_without_equals\n",
    ] {
        fs::write(&cfg, bad_ini).unwrap();
        let err = call(cfg.clone(), &["check"], "").unwrap_err();
        assert!(err.contains("line "), "{bad_ini:?}: {err}");
    }
}

#[test]
fn enterprise_choices_flags_and_secret_refusal_reach_the_connections_file() {
    let dir = Dir::new("enterprise");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    for (choice, kind, input) in [
        ("14", "oracle", "https://db.example\napp\n\nreader\nAPP.people\n"),
        (
            "15",
            "db2",
            "https://db.example\nSAMPLE\ndb.internal\n50001\n\nreader\nAPP\n",
        ),
        ("16", "hana", "\n\nREPORTING\n\nAPP\n"),
    ] {
        let out = call(cfg.clone(), &["add", kind], &format!("{choice}\n{input}")).unwrap();
        assert!(out.contains("14) oracle") && out.contains("15) db2") && out.contains("16) hana"));
        assert!(out.contains(&format!("type = {kind}")));
    }
    call(
        cfg.clone(),
        &[
            "add",
            "alias",
            "--type",
            "saphana",
            "--mode",
            "hdbsql",
            "--userstore-key",
            "REPORTING",
            "--hdbsql-path",
            "hdbsql",
        ],
        "",
    )
    .unwrap();
    let before = fs::read(&cfg).unwrap();
    for flag in ["--db2-password", "--ORDS_TOKEN", "--client-secret", "--secret"] {
        let err = call(cfg.clone(), &["add", "bad", "--type", "db2", flag, "test-only"], "").unwrap_err();
        assert!(err.contains("refused") && !err.contains("test-only"));
    }
    assert_eq!(fs::read(&cfg).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn editor_refuses_secrets_before_replacing_the_saved_file() {
    let dir = Dir::new("editor-refusal");
    let config_dir = dir.0.join("gridpnt");
    fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("connections.ini");
    let clean = "[ok]\ntype=oracle\nconnect=REPORTS\n";
    fs::write(&path, clean).unwrap();
    let editor = dir.0.join("editor");
    fs::write(&editor, "#!/bin/sh\nprintf 'password=private_fixture\\n' >> \"$1\"\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_gridpnt"))
        .args(["config", "edit"])
        .env("VISUAL", &editor)
        .env("XDG_CONFIG_HOME", &dir.0)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!String::from_utf8_lossy(&result.stderr).contains("private_fixture"));
    assert_eq!(fs::read_to_string(path).unwrap(), clean);
    assert_eq!(fs::read_dir(config_dir).unwrap().count(), 1);
}

#[test]
fn search_choices_never_offer_writes_and_keep_aws_settings() {
    let dir = Dir::new("search-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "logs"],
        "17\nhttps://search.example.com\n\nreader\n\n\nlogs-*\nprod\n\n",
    )
    .unwrap();
    assert!(
        out.contains("17) elasticsearch") && out.contains("18) opensearch"),
        "{out}"
    );
    assert!(
        out.contains("type = elasticsearch") && out.contains("pin = logs-*"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("ELASTIC_API_KEY"), "{out}");
    // Elasticsearch is never offered AWS signing; OpenSearch is.
    assert!(
        out.contains("Auth (auto / basic / apikey / bearer / none) [auto]"),
        "{out}"
    );
    let out = call(
        cfg.clone(),
        &["add", "aws"],
        "18\nhttps://x.eu-west-1.es.amazonaws.com\n\n\naws\neu-west-1\n\naoss\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("Auth (auto / basic / apikey / bearer / aws / none) [auto]"),
        "{out}"
    );
    assert!(
        out.contains("type = opensearch") && out.contains("auth = aws") && out.contains("service = aoss"),
        "{out}"
    );
    let err = call(
        cfg.clone(),
        &["add", "bad", "--type", "elasticsearch", "--host", "h", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
    let err = call(
        cfg,
        &[
            "add",
            "bad",
            "--type",
            "elasticsearch",
            "--host",
            "h",
            "--api-key",
            "test-only",
        ],
        "",
    )
    .unwrap_err();
    assert!(err.contains("refused") && !err.contains("test-only"), "{err}");
}

/// `config check` reports sign-in settings that could never work, each with
/// why and what to use instead.
#[test]
fn config_check_reports_auth_that_cannot_work() {
    let dir = Dir::new("check-auth");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    for (body, why, instead) in [
        (
            "type = elasticsearch\nhost = https://search-x.us-east-1.es.amazonaws.com\nauth = aws",
            "no ES|QL",
            "use `type = opensearch` with `auth = aws`",
        ),
        (
            "type = victoriametrics\nhost = https://vm.example.com\nauth = aws",
            "never a VictoriaMetrics server",
            "VICTORIAMETRICS_TOKEN",
        ),
        (
            "type = victoriametrics\nhost = https://vm.example.com\nauth = google",
            "never a VictoriaMetrics server",
            "type = prometheus",
        ),
        (
            "type = victoriametrics\nhost = https://vm.example.com\nauth = azure",
            "never a VictoriaMetrics server",
            "type = prometheus",
        ),
    ] {
        fs::write(
            &cfg,
            format!("[ok]\ntype = sqlite\npath = /tmp/a.db\n\n[bad]\n{body}\n"),
        )
        .unwrap();
        let err = call(cfg.clone(), &["check"], "").unwrap_err();
        assert!(
            err.contains("connection [bad]") && err.contains(why) && err.contains(instead),
            "{body}: {err}"
        );
    }
}

#[test]
fn cql_choices_keep_the_keyspace_and_never_offer_writes() {
    let dir = Dir::new("cql-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "shop"],
        "19\n10.0.0.5\n\nreader\nshop\n\nshop\n\n\n",
    )
    .unwrap();
    assert!(out.contains("19) cassandra") && out.contains("20) scylladb"), "{out}");
    assert!(
        out.contains("type = cassandra") && out.contains("keyspace = shop"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("CASSANDRA_PASSWORD"), "{out}");
    let out = call(
        cfg,
        &[
            "add",
            "scy",
            "--type",
            "scylladb",
            "--host",
            "127.0.0.1",
            "--keyspace",
            "shop",
        ],
        "",
    )
    .unwrap();
    assert!(
        out.contains("type = scylladb") && out.contains("SCYLLA_PASSWORD"),
        "{out}"
    );
}

#[test]
fn redis_and_valkey_wizard_numbers_settings_and_credentials() {
    let dir = Dir::new("redis-cli-settings");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    for (n, kind, env) in [(22, "redis", "REDIS_PASSWORD"), (23, "valkey", "VALKEY_PASSWORD")] {
        let out = call(
            cfg.clone(),
            &["add", kind],
            // ... TLS, trust, login, pins, label.
            &format!("{n}\nrediss://cache.example.org\n6380\nreader\n3\nrequire\n\n\nuser:*\ndev\n\n"),
        )
        .unwrap();
        for expected in [
            "22) redis",
            "23) valkey",
            &format!("type = {kind}"),
            "port = 6380",
            "user = reader",
            "database = 3",
            "pin = user:*",
            env,
            "REDISCLI_AUTH",
        ] {
            assert!(out.contains(expected), "{expected}: {out}");
        }
        assert!(!out.contains("Guarded write mode"));
    }
    let listed = call(cfg.clone(), &["list"], "").unwrap();
    assert!(listed.contains("cache.example.org:6380/3"), "{listed}");
    let err = call(
        cfg.clone(),
        &["add", "bad", "--type", "redis", "--host", "localhost", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
    let flags = call(
        cfg,
        &[
            "add",
            "flags",
            "--type",
            "valkey",
            "--host",
            "localhost",
            "--database",
            "4",
            "--sslmode",
            "require",
            "--trust-server-certificate",
            "on",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("database = 4") && flags.contains("trust_server_certificate = on"),
        "{flags}"
    );
}

#[test]
fn neo4j_choice_asks_for_a_database_and_never_offers_writes() {
    let dir = Dir::new("neo4j-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "graph"],
        "21\nlocalhost\n\nreader\nmovies\n\nPerson\n\n\n",
    )
    .unwrap();
    assert!(out.contains("21) neo4j"), "{out}");
    assert!(
        out.contains("type = neo4j") && out.contains("database = movies") && out.contains("pin = Person"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("NEO4J_PASSWORD"), "{out}");
    let err = call(
        cfg,
        &["add", "bad", "--type", "neo4j", "--host", "h", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
}

#[test]
fn mongodb_choice_24_and_flags_write_the_same_settings() {
    let dir = Dir::new("mongo-config");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "docs"],
        "24\nlocalhost:27018,localhost:27019\n\nreader\naccounts\nshop\nrs0\nrequire\noff\nshop.people\nprod\n\n",
    )
    .unwrap();
    assert!(
        out.contains("24) mongodb") && out.contains("MONGODB_PASSWORD") && !out.contains("Guarded write mode"),
        "{out}"
    );
    let out = call(
        cfg.clone(),
        &[
            "add",
            "flagdocs",
            "--type",
            "mongodb",
            "--host",
            "localhost:27018,localhost:27019",
            "--user",
            "reader",
            "--auth-source",
            "accounts",
            "--database",
            "shop",
            "--replica-set",
            "rs0",
            "--sslmode",
            "require",
            "--trust-server-certificate",
            "off",
            "--pin",
            "shop.people",
        ],
        "",
    )
    .unwrap();
    for s in [
        "type = mongodb",
        "auth_source = accounts",
        "replica_set = rs0",
        "pin = shop.people",
    ] {
        assert!(out.contains(s), "{out}");
    }
    let list = call(cfg.clone(), &["list"], "").unwrap();
    assert!(
        list.contains("mongodb") && list.contains("localhost:27018,localhost:27019/shop"),
        "{list}"
    );
    assert!(
        call(
            cfg,
            &[
                "add",
                "bad",
                "--type",
                "mongodb",
                "--host",
                "localhost",
                "--write",
                "on"
            ],
            ""
        )
        .unwrap_err()
        .contains("only reads")
    );
}

#[test]
fn dynamodb_choice_asks_for_aws_settings_and_never_offers_writes() {
    let dir = Dir::new("dynamodb-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "orders"],
        "25\neu-west-1\nreader\n\norders\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("25) dynamodb"), "{out}");
    assert!(
        out.contains("type = dynamodb") && out.contains("region = eu-west-1") && out.contains("pin = orders"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("AWS credentials"), "{out}");
    let err = call(
        cfg,
        &[
            "add",
            "bad",
            "--type",
            "dynamodb",
            "--region",
            "us-east-1",
            "--write",
            "on",
        ],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
}

#[test]
fn d1_choice_asks_for_account_and_database_ids_and_never_offers_writes() {
    let dir = Dir::new("d1-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(cfg.clone(), &["add", "edge"], "30\nacct123\n0000-db\nusers\n\n\n\n").unwrap();
    assert!(out.contains("30) d1"), "{out}");
    assert!(
        out.contains("type = d1") && out.contains("account_id = acct123") && out.contains("database_id = 0000-db"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("CLOUDFLARE_API_TOKEN"), "{out}");
    let err = call(
        cfg,
        &[
            "add",
            "bad",
            "--type",
            "d1",
            "--account-id",
            "a",
            "--database-id",
            "b",
            "--write",
            "on",
        ],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
}

#[test]
fn kusto_choice_asks_for_a_database_and_never_offers_writes() {
    let dir = Dir::new("kusto-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "adx"],
        "27\nhttps://help.kusto.windows.net\nSamples\n\nSamples\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("27) kusto"), "{out}");
    assert!(
        out.contains("type = kusto") && out.contains("database = Samples") && out.contains("help.kusto.windows.net"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("KUSTO_TOKEN"), "{out}");
    let err = call(
        cfg,
        &[
            "add",
            "bad",
            "--type",
            "kusto",
            "--host",
            "h",
            "--database",
            "d",
            "--write",
            "on",
        ],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
}

#[test]
fn cosmos_choice_asks_for_the_container_and_never_offers_writes() {
    let dir = Dir::new("cosmos-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "docs"],
        "26\nhttps://acct.documents.azure.com:443/\n\nshop\npeople\n\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("26) cosmos"), "{out}");
    assert!(
        out.contains("type = cosmos") && out.contains("database = shop") && out.contains("container = people"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("COSMOS_KEY"), "{out}");
    let err = call(
        cfg,
        &["add", "bad", "--type", "cosmos", "--host", "h", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
}

#[test]
fn spanner_and_firestore_choices_ask_for_google_settings_and_never_offer_writes() {
    let dir = Dir::new("gcp-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "ledger"],
        "28\nmy-project\nmain\nledger\n\n\naccounts\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("28) spanner") && out.contains("29) firestore"), "{out}");
    assert!(
        out.contains("type = spanner") && out.contains("instance = main") && out.contains("database = ledger"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("GOOGLE_APPLICATION_CREDENTIALS"), "{out}");
    let out = call(
        cfg.clone(),
        &["add", "app"],
        "29\nmy-project\n\n\nlocalhost:8080\nusers\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = firestore") && out.contains("host = localhost:8080"),
        "{out}"
    );
    let err = call(
        cfg,
        &["add", "bad", "--type", "firestore", "--project", "p", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
}

#[test]
fn druid_choice_asks_for_a_router_and_never_offers_writes() {
    let dir = Dir::new("druid-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "events"],
        "31\nhttp://localhost:8888\nanalyst\ndruid\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("31) druid"), "{out}");
    assert!(
        out.contains("type = druid") && out.contains("host = http://localhost:8888") && out.contains("user = analyst"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("DRUID_PASSWORD"), "{out}");
    let err = call(
        cfg,
        &["add", "bad", "--type", "druid", "--host", "h", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(err.contains("only reads"), "{err}");
}

#[test]
fn pinot_choice_asks_for_a_broker_and_a_controller() {
    let dir = Dir::new("pinot-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "metrics"],
        "32\nhttp://localhost:8099\nhttp://localhost:9000\n\non\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("32) pinot"), "{out}");
    assert!(
        out.contains("type = pinot")
            && out.contains("controller = http://localhost:9000")
            && out.contains("multistage = on"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("PINOT_TOKEN"), "{out}");
    let flags = call(
        cfg,
        &[
            "add",
            "metrics2",
            "--type",
            "pinot",
            "--host",
            "https://broker.example.com",
            "--controller",
            "https://pinot.example.com",
            "--multistage",
            "on",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("controller = https://pinot.example.com"), "{flags}");
}

#[test]
fn dremio_choice_asks_for_a_url_and_an_optional_cloud_project() {
    let dir = Dir::new("dremio-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "lake"],
        "33\nhttps://dremio.example.com:9047\nanalyst\n\nlake\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("33) dremio"), "{out}");
    assert!(
        out.contains("type = dremio") && out.contains("user = analyst") && out.contains("pin = lake"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("DREMIO_TOKEN"), "{out}");
    let flags = call(
        cfg,
        &[
            "add",
            "cloud",
            "--type",
            "dremio",
            "--host",
            "https://api.dremio.cloud",
            "--project-id",
            "0f1e-2d3c",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("project_id = 0f1e-2d3c"), "{flags}");
}

#[test]
fn teradata_choice_asks_for_the_query_service_and_a_system() {
    let dir = Dir::new("teradata-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "td"],
        "37\nhttps://qs.example.com:1443\ntdprod\ndbc\n\nsales\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("37) teradata"), "{out}");
    assert!(
        out.contains("type = teradata") && out.contains("system = tdprod") && out.contains("user = dbc"),
        "{out}"
    );
    assert!(out.contains("TERADATA_PASSWORD"), "{out}");
    let flags = call(
        cfg,
        &[
            "add",
            "td2",
            "--type",
            "teradata",
            "--host",
            "https://qs.example.com:1443",
            "--system",
            "tdprod",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("system = tdprod"), "{flags}");
}

#[test]
fn hiveserver2_choices_ask_for_a_host_and_never_offer_writes() {
    let dir = Dir::new("hive-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    for (choice, name, ty, port) in [
        ("34", "w1", "hive", "10000"),
        ("35", "w2", "spark", "10000"),
        ("36", "w3", "impala", "21050"),
    ] {
        let out = call(
            cfg.clone(),
            &["add", name],
            &format!("{choice}\nwarehouse.example.com\n\nanalyst\nsales\n\n\n\n"),
        )
        .unwrap();
        assert!(out.contains(&format!("{choice}) {ty}")), "{out}");
        assert!(
            out.contains(&format!("type = {ty}")) && out.contains("database = sales"),
            "{out}"
        );
        assert!(out.contains(&format!("Port [{port}")), "{out}");
        assert!(out.contains("user = analyst"), "{out}");
        assert!(!out.contains("Guarded write mode"), "{out}");
    }
    let flags = call(
        cfg,
        &[
            "add",
            "lake",
            "--type",
            "spark",
            "--host",
            "spark.example.com",
            "--transport",
            "http",
            "--http-path",
            "gateway/cliservice",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("transport = http") && flags.contains("http_path = gateway/cliservice"),
        "{flags}"
    );
}

#[test]
fn prometheus_and_victoriametrics_choices_never_offer_writes() {
    let dir = Dir::new("prometheus-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    for (choice, name, ty, answers) in [
        // user, managed auth, tenant, then pins.
        ("40", "m1", "prometheus", "\n\n\nhttp_"),
        // VictoriaMetrics is never a managed service: user, tenant, pins.
        ("41", "m2", "victoriametrics", "\n\nhttp_"),
    ] {
        let out = call(
            cfg.clone(),
            &["add", name],
            &format!("{choice}\nhttp://localhost:9090\n{answers}\n\n\n\n"),
        )
        .unwrap();
        assert!(out.contains(&format!("{choice}) {ty}")), "{out}");
        assert!(
            out.contains(&format!("type = {ty}")) && out.contains("pin = http_"),
            "{out}"
        );
        assert!(!out.contains("Guarded write mode"), "{out}");
        assert_eq!(out.contains("Managed service auth"), ty == "prometheus", "{out}");
    }
}

#[test]
fn log_store_choices_ask_for_their_settings_and_never_offer_writes() {
    let dir = Dir::new("logs-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // host, user, tenant, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "l1"],
        "68\nhttp://localhost:3100\n\nteam-a\nservice_name\n\n\n",
    )
    .unwrap();
    assert!(out.contains("68) loki") && out.contains("70) cloudwatchlogs"), "{out}");
    assert!(out.contains("Type (1-88 or name)"), "{out}");
    assert!(
        out.contains("type = loki") && out.contains("tenant = team-a") && out.contains("pin = service_name"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("LOKI_TOKEN"),
        "{out}"
    );
    let out = call(
        cfg.clone(),
        &["add", "v1"],
        "69\nhttp://localhost:9428\n\n12:34\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = victorialogs") && out.contains("tenant = 12:34"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    // region, profile, log groups, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "c1"],
        "cloudwatch\nus-east-1\n\n/aws/lambda/api, /ecs/web\n/aws/\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = cloudwatchlogs") && out.contains("log_groups = /aws/lambda/api, /ecs/web"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode") && out.contains("billed"), "{out}");
    let flags = call(
        cfg,
        &[
            "add",
            "c2",
            "--type",
            "logs-insights",
            "--region",
            "eu-west-1",
            "--log-groups",
            "/ecs/web",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("log_groups = /ecs/web"), "{flags}");
}

#[test]
fn splunk_choice_asks_for_the_management_url_and_never_offers_writes() {
    let dir = Dir::new("splunk-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // URL, user, trust, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "s1"],
        "71\nhttps://localhost:8089\nanalyst\non\nmain, web\n\n\n",
    )
    .unwrap();
    assert!(out.contains("71) splunk"), "{out}");
    assert!(
        out.contains("type = splunk")
            && out.contains("host = https://localhost:8089")
            && out.contains("user = analyst")
            && out.contains("trust_server_certificate = on")
            && out.contains("pin = main, web"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("SPLUNK_TOKEN"),
        "{out}"
    );
    let flags = call(
        cfg,
        &[
            "add",
            "s2",
            "--type",
            "splunk",
            "--host",
            "splunk.example.com",
            "--pin",
            "main",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("type = splunk") && flags.contains("pin = main"),
        "{flags}"
    );
    let refused = call(
        dir.0.join("other.ini"),
        &["add", "s3", "--type", "splunk", "--host", "h", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only reads from Splunk"), "{refused}");
}

#[test]
fn solr_choice_asks_for_a_url_and_a_collection_and_never_offers_writes() {
    let dir = Dir::new("solr-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // host, collection, user, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "s1"],
        "72\nhttp://localhost:8983\nproducts\nreader\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("72) solr") && out.contains("type = solr"), "{out}");
    assert!(
        out.contains("collection = products") && out.contains("user = reader"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("SOLR_TOKEN"),
        "{out}"
    );
    let flags = call(
        cfg,
        &[
            "add",
            "s2",
            "--type",
            "solr",
            "--host",
            "https://search.example.com",
            "--collection",
            "reviews",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("type = solr") && flags.contains("collection = reviews"),
        "{flags}"
    );
}

#[test]
fn lakehouse_choices_ask_for_their_catalogs_and_never_offer_writes() {
    let dir = Dir::new("lakehouse-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // Iceberg REST: URL, warehouse, client ID, storage, namespace, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "ice"],
        "73\nhttps://catalog.example.com/api/catalog\nanalytics\nreader\ns3://bucket/wh/\nsales\n\n\n",
    )
    .unwrap();
    assert!(out.contains("73) iceberg") && out.contains("75) deltasharing"), "{out}");
    for line in [
        "type = iceberg",
        "uri = https://catalog.example.com/api/catalog",
        "warehouse = analytics",
        "client_id = reader",
        "storage = s3://bucket/wh/",
        "namespace = sales",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(
        !out.contains("Guarded write mode") && out.contains("ICEBERG_CLIENT_SECRET"),
        "{out}"
    );
    // AWS Glue: no URL, then the service and region.
    let out = call(
        cfg.clone(),
        &["add", "glue"],
        "73\n\nglue\nus-east-1\n123456789012\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("endpoint_type = glue") && out.contains("region = us-east-1"),
        "{out}"
    );
    let out = call(cfg.clone(), &["add", "lake"], "74\n/data/lake/meta.ducklake\n\n\n\n").unwrap();
    assert!(
        out.contains("type = ducklake") && out.contains("catalog = /data/lake/meta.ducklake"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    let out = call(cfg.clone(), &["add", "share"], "75\n/home/x/sales.share\nsales\n\n\n").unwrap();
    assert!(
        out.contains("type = deltasharing")
            && out.contains("profile = /home/x/sales.share")
            && out.contains("share = sales"),
        "{out}"
    );
    let flags = call(
        cfg,
        &[
            "add",
            "s2",
            "--type",
            "deltasharing",
            "--endpoint",
            "https://sharing.example.com/delta-sharing",
            "--share",
            "sales",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("endpoint = https://sharing.example.com/delta-sharing"),
        "{flags}"
    );
}

#[test]
fn dataverse_choice_asks_for_the_environment_and_never_offers_writes() {
    let dir = Dir::new("dataverse-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // host, pins, then env and privacy.
    let out = call(cfg, &["add", "crm"], "80\ncontoso.crm.dynamics.com\n\n\n\n").unwrap();
    assert!(
        out.contains("80) dataverse") && out.contains("type = dataverse"),
        "{out}"
    );
    assert!(out.contains("host = contoso.crm.dynamics.com"), "{out}");
    assert!(
        !out.contains("Guarded write mode") && out.contains("DATAVERSE_TOKEN"),
        "{out}"
    );
}

#[test]
fn access_choice_asks_for_the_file_and_never_offers_writes() {
    let dir = Dir::new("access-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // path, mdbtools directory, then env and privacy.
    let out = call(cfg, &["add", "shop"], "81\n/data/shop.accdb\n\n\n\n").unwrap();
    assert!(out.contains("81) access") && out.contains("type = access"), "{out}");
    assert!(out.contains("path = /data/shop.accdb"), "{out}");
    assert!(!out.contains("Guarded write mode"), "{out}");
}

#[test]
fn sparql_choice_asks_for_the_endpoint_and_never_offers_writes() {
    let dir = Dir::new("sparql-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // endpoint, user, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "kg"],
        "87\nhttp://localhost:3030/ds/sparql\nreader\n\n\n",
    )
    .unwrap();
    assert!(out.contains("87) sparql") && out.contains("type = sparql"), "{out}");
    assert!(
        out.contains("endpoint = http://localhost:3030/ds/sparql") && out.contains("user = reader"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("SPARQL_TOKEN"),
        "{out}"
    );
    let flags = call(
        cfg,
        &[
            "add",
            "fu",
            "--type",
            "fuseki",
            "--host",
            "localhost",
            "--dataset",
            "people",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("type = fuseki") && flags.contains("dataset = people"),
        "{flags}"
    );
}

#[test]
fn questdb_choice_asks_for_a_url_and_never_offers_writes() {
    let dir = Dir::new("questdb-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg,
        &["add", "ticks"],
        "39\nhttp://localhost:9000\nadmin\ntrades\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("39) questdb"), "{out}");
    assert!(out.contains("type = questdb") && out.contains("user = admin"), "{out}");
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("QUESTDB_PASSWORD"), "{out}");
}

#[test]
fn influxdb_choice_asks_for_a_version_and_never_offers_writes() {
    let dir = Dir::new("influxdb-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg,
        &["add", "metrics"],
        "38\nhttp://localhost:8181\n3\ntelegraf\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("38) influxdb"), "{out}");
    assert!(
        out.contains("type = influxdb") && out.contains("version = 3") && out.contains("database = telegraf"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("INFLUX_TOKEN"), "{out}");
}

#[test]
fn document_store_choices_ask_for_their_databases_and_never_offer_writes() {
    let dir = Dir::new("docstore-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "graph"],
        "42\nhttp://localhost:8000\napp\nmain\nreader\ndatabase\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("42) surrealdb"), "{out}");
    for line in [
        "type = surrealdb",
        "namespace = app",
        "database = main",
        "user = reader",
        "auth_level = database",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("SURREALDB_PASSWORD"), "{out}");

    let out = call(
        cfg.clone(),
        &["add", "shop"],
        "arango\nhttp://localhost:8529\n\nroot\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = arangodb") && out.contains("user = root"), "{out}");
    assert!(!out.contains("database ="), "the default _system is not written: {out}");
    assert!(out.contains("ARANGO_PASSWORD"), "{out}");

    let out = call(
        cfg.clone(),
        &["add", "couch"],
        "44\nhttp://localhost:5984\npeople\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = couchdb") && out.contains("database = people"),
        "{out}"
    );
    assert!(!out.contains("auth_level"), "{out}");
    assert!(!out.contains("Guarded write mode"), "{out}");

    let flags = call(
        cfg,
        &[
            "add",
            "graph2",
            "--type",
            "surrealdb",
            "--host",
            "https://surreal.example.com",
            "--namespace",
            "app",
            "--database",
            "main",
            "--auth-level",
            "database",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("namespace = app") && flags.contains("auth_level = database"),
        "{flags}"
    );
}

#[test]
fn couchbase_choice_asks_for_a_bucket_and_scope_and_never_offers_writes() {
    let dir = Dir::new("couchbase-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "travel"],
        "45\ncb.example.com\ntravel-sample\ninventory\nreader\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("45) couchbase"), "{out}");
    for line in [
        "type = couchbase",
        "bucket = travel-sample",
        "scope = inventory",
        "user = reader",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("COUCHBASE_PASSWORD"), "{out}");
    let flags = call(
        cfg,
        &[
            "add",
            "travel2",
            "--type",
            "couchbase",
            "--host",
            "cb.example.com",
            "--bucket",
            "travel-sample",
            "--bucket-scope",
            "inventory",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("bucket = travel-sample") && flags.contains("scope = inventory"),
        "{flags}"
    );
}

#[test]
fn neptune_choice_asks_for_an_endpoint_and_never_offers_writes() {
    let dir = Dir::new("neptune-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg,
        &["add", "graph"],
        "46\ndb.cluster-ro-x.us-east-1.neptune.amazonaws.com\nus-east-1\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("46) neptune"), "{out}");
    assert!(
        out.contains("type = neptune") && out.contains("region = us-east-1"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("ReadDataViaQuery"), "{out}");
}

#[test]
fn yugabytedb_and_documentdb_choices_reuse_their_wire_protocols() {
    let dir = Dir::new("alias-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "yb"],
        "47\nyb.example.com\n\nyugabyte\nreader\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("47) yugabytedb") && out.contains("Port [5433]"), "{out}");
    assert!(
        out.contains("type = yugabytedb") && out.contains("database = yugabyte"),
        "{out}"
    );
    let out = call(cfg.clone(), &["add", "ycql"], "48\nyb.example.com\n\n\n\n\n\n\n\n").unwrap();
    assert!(
        out.contains("type = ycql") && !out.contains("Guarded write mode"),
        "{out}"
    );
    assert!(out.contains("YCQL_PASSWORD"), "{out}");
    let out = call(
        cfg,
        &["add", "docs"],
        "49\ndocdb.example.com\n\nreader\n\n\n\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = documentdb") && out.contains("Amazon RDS CA"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
}

#[test]
fn yugabytedb_and_documentdb_settings_default_to_their_ports_and_tls() {
    use gridpnt::config::{self, CqlFlavor, Kind, SslMode};
    let parse = |text: &str| config::connections(&config::parse_ini(text)).unwrap().remove(0).kind;
    let Kind::Postgres(pg) = parse("[yb]\ntype = yugabytedb\nhost = yb.example.com\ndatabase = yugabyte\n") else {
        panic!("not a PostgreSQL connection")
    };
    assert_eq!(pg.port, 5433);
    let Kind::Cassandra(cql) = parse("[ycql]\ntype = ycql\nhost = yb.example.com\n") else {
        panic!("not a CQL connection")
    };
    assert_eq!((cql.flavor, cql.port), (CqlFlavor::Ycql, 9042));
    let Kind::MongoDb(docs) = parse("[d]\ntype = documentdb\nhost = docdb.example.com\n") else {
        panic!("not a MongoDB connection")
    };
    assert_eq!(docs.sslmode, Some(SslMode::Require));
    let Kind::MongoDb(local) = parse("[d]\ntype = documentdb\nhost = 127.0.0.1\nsslmode = disable\n") else {
        panic!("not a MongoDB connection")
    };
    assert_eq!(local.sslmode, Some(SslMode::Disable));
}

#[test]
fn vector_database_choices_ask_for_a_url_and_never_offer_writes() {
    let dir = Dir::new("vector-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "embeddings"],
        "50\nhttp://localhost:6333\ndocs\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("50) qdrant") && out.contains("55) pinecone"), "{out}");
    assert!(
        out.contains("type = qdrant") && out.contains("collection = docs"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("QDRANT_API_KEY"), "{out}");
    let out = call(
        cfg.clone(),
        &["add", "chroma"],
        "52\nhttp://localhost:8000\nproject\nacme\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("database = project") && out.contains("tenant = acme"),
        "{out}"
    );
    let out = call(cfg.clone(), &["add", "pine"], "55\n\nindex-a\n\n\n\n\n").unwrap();
    assert!(out.contains("type = pinecone") && !out.contains("host ="), "{out}");
    assert!(out.contains("PINECONE_API_KEY"), "{out}");
    let flags = call(
        cfg,
        &[
            "add",
            "w2",
            "--type",
            "weaviate",
            "--host",
            "https://w.example.com",
            "--collection",
            "Article",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("collection = Article"), "{flags}");
}

#[test]
fn protocol_compatible_engines_and_managed_clouds_have_their_own_choices() {
    let dir = Dir::new("compatible-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "mz"],
        "56\nlocalhost\n\nmaterialize\nmaterialize\n\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("56) materialize") && out.contains("66) kvrocks"), "{out}");
    assert!(
        out.contains("type = materialize") && out.contains("Port [6875]"),
        "{out}"
    );
    let out = call(
        cfg.clone(),
        &["add", "dsql"],
        "59\nabc123.dsql.us-east-1.on.aws\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = dsql") && !out.contains("user ="), "{out}");
    let out = call(cfg.clone(), &["add", "kv"], "66\nlocalhost\n\n\n\n\n\n\n\n\n").unwrap();
    assert!(out.contains("type = kvrocks") && out.contains("Port [6666]"), "{out}");
    assert!(!out.contains("Guarded write mode"), "{out}");
    let flags = call(
        cfg,
        &[
            "add",
            "rds",
            "--type",
            "postgres",
            "--host",
            "db.example.com",
            "--database",
            "app",
            "--ssl-ca",
            "/etc/ssl/rds-bundle.pem",
            "--tls-server-name",
            "db.internal",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("ssl_ca = /etc/ssl/rds-bundle.pem") && flags.contains("tls_server_name = db.internal"),
        "{flags}"
    );
}

#[test]
fn managed_redis_logins_ask_for_the_cache_name() {
    let dir = Dir::new("redis-iam-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg,
        &["add", "cache"],
        "22\nrediss://master.my-group.abc123.use1.cache.amazonaws.com\n\napp-user\n\n\n\nelasticache\nmy-group\nus-east-1\n\n\n\n",
    )
    .unwrap();
    for expected in [
        "auth = elasticache",
        "cache_name = my-group",
        "region = us-east-1",
        "user = app-user",
    ] {
        assert!(out.contains(expected), "{expected}: {out}");
    }
}

#[test]
fn azure_monitor_choice_takes_a_workspace_or_an_app() {
    let dir = Dir::new("azuremonitor-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "logs"],
        "67\n00000000-1111-2222-3333-444444444444\nP1D\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("67) azuremonitor") && out.contains("type = azuremonitor"),
        "{out}"
    );
    assert!(
        out.contains("workspace = 00000000-1111-2222-3333-444444444444") && out.contains("timespan = P1D"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("AZURE_MONITOR_TOKEN"),
        "{out}"
    );
    let out = call(cfg, &["add", "web"], "67\napp:abc-123\n\n\n\n\n").unwrap();
    assert!(out.contains("app = abc-123"), "{out}");
}

// Small REST stores (DB-052): choices 82 to 86, each read-only.

#[test]
fn etcd_choice_asks_for_a_url_a_user_and_prefixes_and_never_offers_writes() {
    let dir = Dir::new("etcd-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // URL, user, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "e1"],
        "82\nhttps://etcd.example.com:2379\nreader\n/app/, /config/\n\n\n",
    )
    .unwrap();
    assert!(out.contains("82) etcd"), "{out}");
    for line in [
        "type = etcd",
        "host = https://etcd.example.com:2379",
        "user = reader",
        "pin = /app/, /config/",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(
        !out.contains("Guarded write mode") && out.contains("ETCD_PASSWORD"),
        "{out}"
    );
    let refused = call(
        dir.0.join("other.ini"),
        &["add", "e2", "--type", "etcd", "--host", "h", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only reads from etcd"), "{refused}");
    let flags = call(cfg, &["add", "e3", "--type", "etcd", "--host", "localhost"], "").unwrap();
    assert!(flags.contains("type = etcd"), "{flags}");
}

#[test]
fn azure_table_choice_takes_an_account_or_an_endpoint_and_never_offers_writes() {
    let dir = Dir::new("azuretable-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // Account, table, pins, then env and privacy.
    let out = call(cfg.clone(), &["add", "t1"], "83\nmystorage\npeople\n\n\n\n").unwrap();
    assert!(out.contains("83) azuretable"), "{out}");
    assert!(
        out.contains("type = azuretable") && out.contains("account = mystorage") && out.contains("table = people"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("AZURE_TABLE_SAS"),
        "{out}"
    );
    // No account: an endpoint URL (Azurite's, here).
    let out = call(
        cfg.clone(),
        &["add", "t2"],
        "83\n\nhttp://127.0.0.1:10002/devstoreaccount1\n\npeople\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("host = http://127.0.0.1:10002/devstoreaccount1") && out.contains("pin = people"),
        "{out}"
    );
    let flags = call(
        cfg,
        &[
            "add",
            "t3",
            "--type",
            "azuretable",
            "--account",
            "mystorage",
            "--table",
            "orders",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("table = orders"), "{flags}");
    let refused = call(
        dir.0.join("other.ini"),
        &[
            "add",
            "t4",
            "--type",
            "azuretable",
            "--account",
            "mystorage",
            "--write",
            "on",
        ],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only reads from Azure Table Storage"), "{refused}");
}

#[test]
fn tdengine_choice_asks_for_a_url_user_and_database_and_never_offers_writes() {
    let dir = Dir::new("tdengine-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // URL, user, database, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "iot"],
        "84\nhttp://localhost:6041\nreader\npower\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("84) tdengine"), "{out}");
    for line in [
        "type = tdengine",
        "host = http://localhost:6041",
        "user = reader",
        "database = power",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(
        !out.contains("Guarded write mode") && out.contains("TDENGINE_PASSWORD"),
        "{out}"
    );
    let refused = call(
        dir.0.join("other.ini"),
        &["add", "t2", "--type", "tdengine", "--host", "h", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only reads from TDengine"), "{refused}");
}

#[test]
fn firebird_choice_88_asks_for_host_database_and_user_and_never_offers_writes() {
    let dir = Dir::new("firebird-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // Host, port, database, user, role, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "shop"],
        "88\ndb.example.com\n\n/data/shop.fdb\nreader\nREPORTING\nPEOPLE, ORDERS\n\n\n",
    )
    .unwrap();
    assert!(out.contains("88) firebird"), "{out}");
    for line in [
        "type = firebird",
        "host = db.example.com",
        "database = /data/shop.fdb",
        "user = reader",
        "role = REPORTING",
        "pin = PEOPLE, ORDERS",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(!out.contains("port ="), "{out}");
    assert!(
        !out.contains("Guarded write mode") && out.contains("ISC_PASSWORD"),
        "{out}"
    );
    let listed = call(cfg, &["list"], "").unwrap();
    assert!(
        listed.contains("firebird") && listed.contains("db.example.com/3050:/data/shop.fdb"),
        "{listed}"
    );
    // Flags: writes are refused, and so is plain text to another machine.
    let refused = call(
        dir.0.join("other.ini"),
        &[
            "add",
            "f2",
            "--type",
            "firebird",
            "--host",
            "h",
            "--database",
            "d",
            "--write",
            "on",
        ],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only reads from Firebird"), "{refused}");
    let refused = call(
        dir.0.join("other.ini"),
        &[
            "add",
            "f3",
            "--type",
            "firebird",
            "--host",
            "db.example.com",
            "--database",
            "d",
            "--wire-crypt",
            "off",
        ],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only for a server on this machine"), "{refused}");
    let local = call(
        dir.0.join("other.ini"),
        &[
            "add",
            "f4",
            "--type",
            "firebird",
            "--host",
            "127.0.0.1",
            "--database",
            "d",
            "--wire-crypt",
            "off",
        ],
        "",
    )
    .unwrap();
    assert!(local.contains("wire_crypt = off"), "{local}");
}

#[test]
fn rqlite_choice_asks_for_a_url_user_and_level_and_never_offers_writes() {
    let dir = Dir::new("rqlite-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // URL, user, level, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "r1"],
        "85\nhttp://localhost:4001\nreader\nweak\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("85) rqlite"), "{out}");
    for line in [
        "type = rqlite",
        "host = http://localhost:4001",
        "user = reader",
        "level = weak",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(
        !out.contains("Guarded write mode") && out.contains("RQLITE_PASSWORD"),
        "{out}"
    );
    let flags = call(
        cfg,
        &[
            "add",
            "r2",
            "--type",
            "rqlite",
            "--host",
            "localhost",
            "--level",
            "strong",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("level = strong"), "{flags}");
    let refused = call(
        dir.0.join("other.ini"),
        &["add", "r3", "--type", "rqlite", "--host", "h", "--level", "eventual"],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("invalid `level`"), "{refused}");
}

#[test]
fn meilisearch_choice_asks_for_a_url_and_an_index_and_never_offers_writes() {
    let dir = Dir::new("meilisearch-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // URL, index, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "m1"],
        "86\nhttp://localhost:7700\nmovies\nmovies, books\n\n\n",
    )
    .unwrap();
    assert!(out.contains("86) meilisearch"), "{out}");
    for line in [
        "type = meilisearch",
        "host = http://localhost:7700",
        "index = movies",
        "pin = movies, books",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(
        !out.contains("Guarded write mode") && out.contains("MEILISEARCH_API_KEY"),
        "{out}"
    );
    let flags = call(
        cfg,
        &[
            "add",
            "m2",
            "--type",
            "meilisearch",
            "--host",
            "localhost",
            "--index",
            "books",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("index = books"), "{flags}");
    let listed = call(dir.0.join("connections.ini"), &["list"], "").unwrap();
    assert!(
        listed.contains("meilisearch") && listed.contains("(movies)"),
        "{listed}"
    );
}

#[test]
fn sheets_choice_76_asks_for_a_spreadsheet_and_never_offers_writes() {
    let dir = Dir::new("sheets-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // spreadsheet, header, credentials file, pins, then env and privacy.
    let out = call(cfg.clone(), &["add", "budget"], "76\nabc_DEF-1\noff\n\nBudget\n\n\n").unwrap();
    assert!(out.contains("76) sheets") && out.contains("type = sheets"), "{out}");
    assert!(
        out.contains("spreadsheet = abc_DEF-1") && out.contains("header = off") && out.contains("pin = Budget"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("spreadsheets.readonly"),
        "{out}"
    );
    let flags = call(
        cfg.clone(),
        &["add", "b2", "--type", "sheets", "--spreadsheet", "s1", "--header", "on"],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("spreadsheet = s1") && flags.contains("header = on"),
        "{flags}"
    );
    let alias = call(cfg.clone(), &["add", "b3"], "gsheets\ns2\n\n\n\n\n\n").unwrap();
    assert!(alias.contains("type = sheets"), "{alias}");
    let list = call(cfg, &["list"], "").unwrap();
    assert!(list.contains("spreadsheet abc_DEF-1"), "{list}");
    let refused = call(
        dir.0.join("other.ini"),
        &["add", "w", "--type", "sheets", "--spreadsheet", "s", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only reads from Google Sheets"), "{refused}");
}

#[test]
fn excel_online_choice_77_names_one_workbook_and_never_offers_writes() {
    let dir = Dir::new("excelonline-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // A OneDrive path, then header, pins, env and privacy.
    let out = call(cfg.clone(), &["add", "q1"], "77\n/Reports/Q1.xlsx\n\nSummary\n\n\n").unwrap();
    assert!(
        out.contains("77) excelonline") && out.contains("type = excelonline"),
        "{out}"
    );
    assert!(
        out.contains("path = /Reports/Q1.xlsx") && out.contains("pin = Summary"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("GRAPH_TOKEN"),
        "{out}"
    );
    // No path: a SharePoint site and a path in it.
    let out = call(
        cfg.clone(),
        &["add", "q2"],
        "77\n\ncontoso.sharepoint.com,1,2\n/Shared/Q2.xlsx\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("site = contoso.sharepoint.com,1,2") && out.contains("path = /Shared/Q2.xlsx"),
        "{out}"
    );
    // Neither: a drive and an item.
    let out = call(cfg.clone(), &["add", "q3"], "77\n\n\nb!drive\n01ITEM\noff\n\n\n\n").unwrap();
    assert!(
        out.contains("drive = b!drive") && out.contains("item = 01ITEM") && out.contains("header = off"),
        "{out}"
    );
    let flags = call(
        cfg.clone(),
        &[
            "add",
            "q4",
            "--type",
            "excelonline",
            "--site",
            "s.sharepoint.com,1,2",
            "--item",
            "01X",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("site = s.sharepoint.com,1,2") && flags.contains("item = 01X"),
        "{flags}"
    );
    let list = call(cfg, &["list"], "").unwrap();
    assert!(list.contains("onedrive /Reports/Q1.xlsx"), "{list}");
}

#[test]
fn salesforce_choice_78_takes_a_cli_org_or_an_instance_and_never_offers_writes() {
    let dir = Dir::new("salesforce-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // A CLI org, the API version, pins, then env and privacy.
    let out = call(cfg.clone(), &["add", "crm"], "78\nmy-org\n\nAccount, Contact\n\n\n").unwrap();
    assert!(
        out.contains("78) salesforce") && out.contains("type = salesforce"),
        "{out}"
    );
    assert!(
        out.contains("org = my-org") && out.contains("pin = Account, Contact"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("sf org login web"),
        "{out}"
    );
    // No org: the instance URL, for a token in SF_ACCESS_TOKEN.
    let out = call(
        cfg.clone(),
        &["add", "crm2"],
        "78\n\nhttps://acme.my.salesforce.com\n62.0\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("instance_url = https://acme.my.salesforce.com")
            && out.contains("api_version = 62.0")
            && out.contains("SF_ACCESS_TOKEN"),
        "{out}"
    );
    let flags = call(
        cfg.clone(),
        &[
            "add",
            "crm3",
            "--type",
            "salesforce",
            "--org",
            "other@example.com",
            "--api-version",
            "61.0",
        ],
        "",
    )
    .unwrap();
    assert!(
        flags.contains("org = other@example.com") && flags.contains("api_version = 61.0"),
        "{flags}"
    );
    let refused = call(
        dir.0.join("other.ini"),
        &["add", "w", "--type", "salesforce", "--org", "o", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(refused.contains("only reads from Salesforce"), "{refused}");
    let list = call(cfg, &["list"], "").unwrap();
    assert!(list.contains("org my-org"), "{list}");
}

#[test]
fn firebase_choice_79_asks_for_a_database_and_never_offers_writes() {
    let dir = Dir::new("firebase-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // database, region, credentials file, emulator, pins, then env and privacy.
    let out = call(cfg.clone(), &["add", "app"], "79\nmy-db\neurope-west1\n\n\nusers\n\n\n").unwrap();
    assert!(out.contains("79) firebase") && out.contains("type = firebase"), "{out}");
    assert!(
        out.contains("database = my-db") && out.contains("region = europe-west1") && out.contains("pin = users"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("FIREBASE_DATABASE_TOKEN"),
        "{out}"
    );
    let flags = call(
        cfg.clone(),
        &[
            "add",
            "app2",
            "--type",
            "firebase",
            "--database",
            "my-db",
            "--host",
            "localhost:9000",
        ],
        "",
    )
    .unwrap();
    assert!(flags.contains("host = localhost:9000"), "{flags}");
    let refused = call(
        dir.0.join("other.ini"),
        &["add", "w", "--type", "rtdb", "--database", "d", "--write", "on"],
        "",
    )
    .unwrap_err();
    assert!(
        refused.contains("only reads from the Firebase Realtime Database"),
        "{refused}"
    );
    let list = call(cfg, &["list"], "").unwrap();
    assert!(list.contains("my-db (europe-west1)"), "{list}");
}
