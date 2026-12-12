//! End-to-end tests for `gridpnt config` (interactive wizard, flags, list, show,
//! remove, check, comment preservation, and secret-flag refusal).

#[path = "common/dir.rs"]
mod dir;

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use dir::Dir;
use gridpnt::config_cli::{run_at, run_with_io};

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

    // Remove asks first, and leaves the other section intact.
    assert_eq!(
        call(cfg.clone(), &["remove", "sf_free"], "n\n").unwrap_err(),
        "cancelled"
    );
    let removed = call(cfg.clone(), &["remove", "sf_free"], "y\n").unwrap();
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
    // name -> type (by name) -> profile (empty) -> account -> user -> warehouse ->
    // role (empty) -> database (empty) -> schema (empty) -> auth (keypair) ->
    // private_key_file -> pin -> env -> write (off) -> allow (none)
    let answers = concat!(
        "sf_kp\n",
        "snowflake\n",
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
        let isolated = isolated::Isolated::new("config-cli");
        isolated
            .gridpnt()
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
    // A test build keeps a folder the test gives it, in the temporary
    // folder, rather than moving it into its sandbox (src/env_folder.rs).
    let file = dir.0.join("gridpnt").join("connections.ini");
    assert_eq!(path_str.trim(), file.display().to_string());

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
    assert!(fs::read_to_string(&file).unwrap().contains("[demo]"));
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
    for (kind, input) in [
        ("oracle", "https://db.example\napp\n\nreader\nAPP.people\n"),
        ("db2", "https://db.example\nSAMPLE\ndb.internal\n50001\n\nreader\nAPP\n"),
        ("hana", "\n\nREPORTING\n\nAPP\n"),
    ] {
        let out = call(cfg.clone(), &["add", kind], &format!("{kind}\n{input}")).unwrap();
        assert!(out.contains("1) Relational databases"), "{out}");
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
    let isolated = isolated::Isolated::new("config-cli");
    let result = isolated
        .gridpnt()
        .args(["config", "edit"])
        .env("VISUAL", &editor)
        // The editor is the one program gridpnt may start.
        .env("GRIDPNT_TEST_STANDINS", &editor)
        .env("XDG_CONFIG_HOME", &dir.0)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!String::from_utf8_lossy(&result.stderr).contains("private_fixture"));
    assert_eq!(fs::read_to_string(path).unwrap(), clean);
    assert_eq!(fs::read_dir(config_dir).unwrap().count(), 1);
}

#[test]
fn editing_the_file_cannot_allow_an_agent_more_unasked() {
    let dir = Dir::new("editor-allow");
    let config_dir = dir.0.join("gridpnt");
    fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("connections.ini");
    let clean = "[shop]\ntype = sqlite\npath = shop.db\n";
    fs::write(&path, clean).unwrap();
    // The "editor" copies in a version that allows an agent its own queries.
    let edited = dir.0.join("edited.ini");
    fs::write(&edited, format!("{clean}allow = queries\n")).unwrap();
    let editor = if cfg!(windows) {
        let script = dir.0.join("copier.cmd");
        fs::write(&script, format!("@copy /y \"{}\" %1 >nul\r\n", edited.display())).unwrap();
        script
    } else {
        let script = dir.0.join("copier.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\nexec /bin/cp '{}' \"$1\"\n", edited.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        }
        script
    };
    // The editor is the one program gridpnt may start.
    let isolated = isolated::Isolated::new("config-cli");
    let result = isolated
        .gridpnt()
        .args(["config", "edit"])
        .env("VISUAL", &editor)
        .env("GRIDPNT_TEST_STANDINS", &editor)
        .env("APPDATA", &dir.0)
        .env("XDG_CONFIG_HOME", &dir.0)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!result.status.success());
    let refused = String::from_utf8_lossy(&result.stderr);
    assert!(
        refused.contains("allows an agent more of [shop] (queries)"),
        "{refused}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), clean);

    // An allowed connection pointed at another file is granted afresh.
    let allowed = format!("{clean}allow = queries\n");
    fs::write(&path, &allowed).unwrap();
    fs::write(&edited, allowed.replace("shop.db", "other.db")).unwrap();
    let result = isolated
        .gridpnt()
        .args(["config", "edit"])
        .env("VISUAL", &editor)
        .env("GRIDPNT_TEST_STANDINS", &editor)
        .env("APPDATA", &dir.0)
        .env("XDG_CONFIG_HOME", &dir.0)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!result.status.success());
    let refused = String::from_utf8_lossy(&result.stderr);
    assert!(refused.contains("allows an agent more of [shop]"), "{refused}");
    assert_eq!(fs::read_to_string(&path).unwrap(), allowed);
}
/// `config edit` saves nothing when connections.ini changed while the
/// editor was open, rather than overwrite the other change (IFACE-009).
#[test]
fn editing_refuses_when_the_file_changed_meanwhile() {
    let dir = Dir::new("editor-changed");
    let config_dir = dir.0.join("gridpnt");
    fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("connections.ini");
    fs::write(&path, "[shop]\ntype = sqlite\npath = shop.db\n").unwrap();
    let other = "[shop]\ntype = sqlite\npath = other.db\n";
    fs::write(dir.0.join("other.ini"), other).unwrap();
    // The "editor" leaves its draft alone, but meanwhile something else
    // rewrites the real file.
    let editor = if cfg!(windows) {
        let script = dir.0.join("changer.cmd");
        fs::write(
            &script,
            "@copy /y \"%~dp0other.ini\" \"%~dp0gridpnt\\connections.ini\" >nul\r\n",
        )
        .unwrap();
        script.display().to_string()
    } else {
        // Only the system's own cp, by its full path: PATH holds nothing.
        let script = dir.0.join("changer.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nexec /bin/cp '{}' '{}'\n",
                dir.0.join("other.ini").display(),
                path.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        }
        script.display().to_string()
    };
    // The editor is the one program gridpnt may start.
    let isolated = isolated::Isolated::new("config-cli");
    let result = isolated
        .gridpnt()
        .args(["config", "edit"])
        .env("VISUAL", &editor)
        .env("GRIDPNT_TEST_STANDINS", &editor)
        .env("APPDATA", &dir.0)
        .env("XDG_CONFIG_HOME", &dir.0)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!result.status.success());
    let refused = String::from_utf8_lossy(&result.stderr);
    assert!(refused.contains("changed while the editor was open"), "{refused}");
    assert_eq!(fs::read_to_string(&path).unwrap(), other, "the other change is kept");
}

#[test]
fn search_choices_never_offer_writes_and_keep_aws_settings() {
    let dir = Dir::new("search-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "logs"],
        "9\n1\nhttps://search.example.com\n\nreader\n\n\nlogs-*\nprod\n\n",
    )
    .unwrap();
    assert!(
        out.contains("9) Search engines") && out.contains("1) elasticsearch") && out.contains("3) opensearch"),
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
        "opensearch\nhttps://x.eu-west-1.es.amazonaws.com\n\n\naws\neu-west-1\n\naoss\n\n\n\n\n",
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
        "7\n1\n10.0.0.5\n\nreader\nshop\n\nshop\n\n\n",
    )
    .unwrap();
    assert!(out.contains("1) cassandra") && out.contains("2) scylladb"), "{out}");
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
    for (kind, env) in [("redis", "REDIS_PASSWORD"), ("valkey", "VALKEY_PASSWORD")] {
        let out = call(
            cfg.clone(),
            &["add", kind],
            // ... TLS, trust, login, pins, label.
            &format!("{kind}\nrediss://cache.example.org\n6380\nreader\n3\nrequire\n\n\nuser:*\ndev\n\n"),
        )
        .unwrap();
        for expected in [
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
        "neo4j\nlocalhost\n\nreader\nmovies\n\nPerson\n\n\n",
    )
    .unwrap();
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
fn mongodb_choice_and_flags_write_the_same_settings() {
    let dir = Dir::new("mongo-config");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let out = call(
        cfg.clone(),
        &["add", "docs"],
        "mongodb\nlocalhost:27018,localhost:27019\n\nreader\naccounts\nshop\nrs0\nrequire\noff\nshop.people\nprod\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = mongodb") && out.contains("MONGODB_PASSWORD") && !out.contains("Guarded write mode"),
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
        "dynamodb\neu-west-1\nreader\n\norders\n\n\n\n",
    )
    .unwrap();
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
    let out = call(cfg.clone(), &["add", "edge"], "d1\nacct123\n0000-db\nusers\n\n\n\n").unwrap();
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
        "kusto\nhttps://help.kusto.windows.net\nSamples\n\nSamples\n\n\n\n",
    )
    .unwrap();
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
        "cosmos\nhttps://acct.documents.azure.com:443/\n\nshop\npeople\n\n\n\n\n\n\n",
    )
    .unwrap();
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
        "spanner\nmy-project\nmain\nledger\n\n\naccounts\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = spanner") && out.contains("instance = main") && out.contains("database = ledger"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("GOOGLE_APPLICATION_CREDENTIALS"), "{out}");
    let out = call(
        cfg.clone(),
        &["add", "app"],
        "firestore\nmy-project\n\n\nlocalhost:8080\nusers\n\n\n\n",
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
        "druid\nhttp://localhost:8888\nanalyst\ndruid\n\n\n\n",
    )
    .unwrap();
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
        "pinot\nhttp://localhost:8099\nhttp://localhost:9000\n\non\n\n\n\n\n",
    )
    .unwrap();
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
        "dremio\nhttps://dremio.example.com:9047\nanalyst\n\nlake\n\n\n\n",
    )
    .unwrap();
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
        "teradata\nhttps://qs.example.com:1443\ntdprod\ndbc\n\nsales\n\n\n\n",
    )
    .unwrap();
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
    for (name, ty, port) in [
        ("w1", "hive", "10000"),
        ("w2", "spark", "10000"),
        ("w3", "impala", "21050"),
    ] {
        let out = call(
            cfg.clone(),
            &["add", name],
            &format!("{ty}\nwarehouse.example.com\n\nanalyst\nsales\n\n\n\n"),
        )
        .unwrap();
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
    for (name, ty, answers) in [
        // user, managed auth, tenant, then pins.
        ("m1", "prometheus", "\n\n\nhttp_"),
        // VictoriaMetrics is never a managed service: user, tenant, pins.
        ("m2", "victoriametrics", "\n\nhttp_"),
    ] {
        let out = call(
            cfg.clone(),
            &["add", name],
            &format!("{ty}\nhttp://localhost:9090\n{answers}\n\n\n\n"),
        )
        .unwrap();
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
        "11\n4\nhttp://localhost:3100\n\nteam-a\nservice_name\n\n\n",
    )
    .unwrap();
    assert!(out.contains("4) loki") && out.contains("3) cloudwatchlogs"), "{out}");
    assert!(out.contains("Database name or kind (1-13)"), "{out}");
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
        "victorialogs\nhttp://localhost:9428\n\n12:34\n\n\n\n",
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
    // An alias is saved as typed: `type =` takes it too.
    assert!(
        out.contains("type = cloudwatch\n") && out.contains("log_groups = /aws/lambda/api, /ecs/web"),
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
        "splunk\nhttps://localhost:8089\nanalyst\non\nmain, web\n\n\n",
    )
    .unwrap();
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
        "solr\nhttp://localhost:8983\nproducts\nreader\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = solr"), "{out}");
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
        "3\n4\nhttps://catalog.example.com/api/catalog\nanalytics\nreader\ns3://bucket/wh/\nsales\n\n\n",
    )
    .unwrap();
    assert!(out.contains("4) iceberg") && out.contains("1) deltasharing"), "{out}");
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
        "iceberg\n\nglue\nus-east-1\n123456789012\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("endpoint_type = glue") && out.contains("region = us-east-1"),
        "{out}"
    );
    let out = call(
        cfg.clone(),
        &["add", "lake"],
        "ducklake\n/data/lake/meta.ducklake\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = ducklake") && out.contains("catalog = /data/lake/meta.ducklake"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    let out = call(
        cfg.clone(),
        &["add", "share"],
        "deltasharing\n/home/x/sales.share\nsales\n\n\n",
    )
    .unwrap();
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
    let out = call(cfg, &["add", "crm"], "dataverse\ncontoso.crm.dynamics.com\n\n\n\n").unwrap();
    assert!(out.contains("type = dataverse"), "{out}");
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
    let out = call(cfg, &["add", "shop"], "access\n/data/shop.accdb\n\n\n\n").unwrap();
    assert!(out.contains("type = access"), "{out}");
    assert!(out.contains("path = /data/shop.accdb"), "{out}");
    assert!(!out.contains("Guarded write mode"), "{out}");
}

#[test]
fn sparql_choice_asks_for_the_endpoint_and_never_offers_writes() {
    let dir = Dir::new("sparql-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // endpoint, user, auth, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "kg"],
        "sparql\nhttp://localhost:3030/ds/sparql\nreader\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = sparql") && !out.contains("auth ="), "{out}");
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
        "questdb\nhttp://localhost:9000\nadmin\ntrades\n\n\n\n",
    )
    .unwrap();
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
        "influxdb\nhttp://localhost:8181\n3\n\ntelegraf\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("Query language (sql / influxql) [sql]"), "{out}");
    // `user` works on every version, so the question names none.
    assert!(
        out.contains("User [optional; password from INFLUX_PASSWORD]") && !out.contains("(version 1)"),
        "{out}"
    );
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
        "surrealdb\nhttp://localhost:8000\napp\nmain\nreader\ndatabase\n\n\n\n\n",
    )
    .unwrap();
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
    assert!(out.contains("type = arango\n") && out.contains("user = root"), "{out}");
    assert!(!out.contains("database ="), "the default _system is not written: {out}");
    assert!(out.contains("ARANGO_PASSWORD"), "{out}");

    let out = call(
        cfg.clone(),
        &["add", "couch"],
        "couchdb\nhttp://localhost:5984\npeople\n\n\n\n\n\n",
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
        "couchbase\ncb.example.com\ntravel-sample\ninventory\nreader\n\n\n\n\n",
    )
    .unwrap();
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
        "neptune\ndb.cluster-ro-x.us-east-1.neptune.amazonaws.com\nus-east-1\n\n\n\n\n\n",
    )
    .unwrap();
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
        "yugabytedb\nyb.example.com\n\nyugabyte\nreader\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("Port [5433]"), "{out}");
    assert!(
        out.contains("type = yugabytedb") && out.contains("database = yugabyte"),
        "{out}"
    );
    let out = call(cfg.clone(), &["add", "ycql"], "ycql\nyb.example.com\n\n\n\n\n\n\n\n").unwrap();
    assert!(
        out.contains("type = ycql") && !out.contains("Guarded write mode"),
        "{out}"
    );
    assert!(out.contains("YCQL_PASSWORD"), "{out}");
    let out = call(
        cfg,
        &["add", "docs"],
        "documentdb\ndocdb.example.com\n\nreader\n\n\n\n\n\n\n\n\n",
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
        "qdrant\nhttp://localhost:6333\ndocs\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = qdrant") && out.contains("collection = docs"),
        "{out}"
    );
    assert!(!out.contains("Guarded write mode"), "{out}");
    assert!(out.contains("QDRANT_API_KEY"), "{out}");
    let out = call(
        cfg.clone(),
        &["add", "chroma"],
        "chroma\nhttp://localhost:8000\nproject\nacme\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("database = project") && out.contains("tenant = acme"),
        "{out}"
    );
    let out = call(cfg.clone(), &["add", "pine"], "pinecone\n\nindex-a\n\n\n\n\n").unwrap();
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
        "materialize\nlocalhost\n\nmaterialize\nmaterialize\n\n\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("type = materialize") && out.contains("Port [6875]"),
        "{out}"
    );
    let out = call(
        cfg.clone(),
        &["add", "dsql"],
        "dsql\nabc123.dsql.us-east-1.on.aws\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = dsql") && !out.contains("user ="), "{out}");
    let out = call(cfg.clone(), &["add", "kv"], "kvrocks\nlocalhost\n\n\n\n\n\n\n\n\n").unwrap();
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
        "redis\nrediss://master.my-group.abc123.use1.cache.amazonaws.com\n\napp-user\n\n\n\nelasticache\nmy-group\non\nus-east-1\nprod\n\n\n\n",
    )
    .unwrap();
    for expected in [
        "auth = elasticache",
        "cache_name = my-group",
        "serverless = on",
        "region = us-east-1",
        "profile = prod",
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
        "azuremonitor\n00000000-1111-2222-3333-444444444444\nP1D\n\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = azuremonitor"), "{out}");
    assert!(
        out.contains("workspace = 00000000-1111-2222-3333-444444444444") && out.contains("timespan = P1D"),
        "{out}"
    );
    assert!(
        !out.contains("Guarded write mode") && out.contains("AZURE_MONITOR_TOKEN"),
        "{out}"
    );
    let out = call(cfg.clone(), &["add", "web"], "azuremonitor\napp:abc-123\n\n\n\n\n").unwrap();
    assert!(out.contains("app = abc-123"), "{out}");
    // Application Insights asks for the application ID itself.
    let out = call(cfg, &["add", "web2"], "appinsights\nabc-456\n\n\n\n\n").unwrap();
    assert!(
        out.contains("Application Insights application ID")
            && out.contains("type = appinsights")
            && out.contains("app = abc-456"),
        "{out}"
    );
}

// Small REST stores (DB-052), each read-only.

#[test]
fn etcd_choice_asks_for_a_url_a_user_and_prefixes_and_never_offers_writes() {
    let dir = Dir::new("etcd-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // URL, user, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "e1"],
        "etcd\nhttps://etcd.example.com:2379\nreader\n/app/, /config/\n\n\n",
    )
    .unwrap();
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
    let out = call(cfg.clone(), &["add", "t1"], "azuretable\nmystorage\npeople\n\n\n\n").unwrap();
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
        "azuretable\n\nhttp://127.0.0.1:10002/devstoreaccount1\n\npeople\n\n\n",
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
        "tdengine\nhttp://localhost:6041\nreader\npower\n\n\n\n",
    )
    .unwrap();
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
fn firebird_choice_asks_for_host_database_and_user_and_never_offers_writes() {
    let dir = Dir::new("firebird-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // Host, port, database, user, role, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "shop"],
        "firebird\ndb.example.com\n\n/data/shop.fdb\nreader\nREPORTING\nPEOPLE, ORDERS\n\n\n",
    )
    .unwrap();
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
        "rqlite\nhttp://localhost:4001\nreader\nweak\n\n\n\n",
    )
    .unwrap();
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
        "meilisearch\nhttp://localhost:7700\nmovies\nmovies, books\n\n\n",
    )
    .unwrap();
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
fn sheets_choice_asks_for_a_spreadsheet_and_never_offers_writes() {
    let dir = Dir::new("sheets-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // spreadsheet, header, credentials file, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "budget"],
        "sheets\nabc_DEF-1\noff\n\nBudget\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = sheets"), "{out}");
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
    // An alias is saved as typed: `type =` takes it too.
    let alias = call(cfg.clone(), &["add", "b3"], "gsheets\ns2\n\n\n\n\n\n").unwrap();
    assert!(alias.contains("type = gsheets"), "{alias}");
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
fn excel_online_choice_names_one_workbook_and_never_offers_writes() {
    let dir = Dir::new("excelonline-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // A OneDrive path, then header, pins, env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "q1"],
        "excelonline\n/Reports/Q1.xlsx\n\nSummary\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = excelonline"), "{out}");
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
        "excelonline\n\ncontoso.sharepoint.com,1,2\n/Shared/Q2.xlsx\n\n\n\n\n",
    )
    .unwrap();
    assert!(
        out.contains("site = contoso.sharepoint.com,1,2") && out.contains("path = /Shared/Q2.xlsx"),
        "{out}"
    );
    // Neither: a drive and an item.
    let out = call(
        cfg.clone(),
        &["add", "q3"],
        "excelonline\n\n\nb!drive\n01ITEM\noff\n\n\n\n",
    )
    .unwrap();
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
fn salesforce_choice_takes_a_cli_org_or_an_instance_and_never_offers_writes() {
    let dir = Dir::new("salesforce-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // A CLI org, the API version, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "crm"],
        "salesforce\nmy-org\n\nAccount, Contact\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = salesforce"), "{out}");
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
        "salesforce\n\nhttps://acme.my.salesforce.com\n62.0\n\n\n\n",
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
fn firebase_choice_asks_for_a_database_and_never_offers_writes() {
    let dir = Dir::new("firebase-cli");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // database, region, credentials file, emulator, pins, then env and privacy.
    let out = call(
        cfg.clone(),
        &["add", "app"],
        "firebase\nmy-db\neurope-west1\n\n\nusers\n\n\n",
    )
    .unwrap();
    assert!(out.contains("type = firebase"), "{out}");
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

/// The connection saved as `name`, read back by the real parser.
fn saved(cfg: &Path, name: &str) -> gridpnt::config::Kind {
    let text = fs::read_to_string(cfg).unwrap();
    let connections = gridpnt::config::connections(&gridpnt::config::parse_ini(&text)).unwrap();
    connections.into_iter().find(|c| c.name == name).unwrap().kind
}

/// Every product the old list left out is offered by its own name, as are
/// the aliases it refused, and each is saved as the `type` typed, so the
/// connection behaves as that product: Presto keeps Presto's headers,
/// CockroachDB its port, a SPARQL store its endpoint's path.
#[test]
fn every_product_is_offered_by_name_and_saved_as_its_own_type() {
    use gridpnt::config::{InfluxVersion, Kind, MssqlAuth, PromFlavor, RedisFlavor, SparqlFlavor};
    let dir = Dir::new("cfg-cli-products");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    // PostgreSQL: host, port, database, user, auth, TLS and pins, then the
    // label, write mode and privacy mode. MySQL adds the certificate.
    let postgres = "db.example.com\n\nshop\n\n\n\n\n\n\n\n";
    let mysql = "db.example.com\n\nshop\n\n\n\n\n\n\n\n\n";
    // Azure SQL and Synapse: Entra ID unless told otherwise, so no user.
    let azure = "srv.example.net\n\nshop\n\n\n\n\n\n\n\n";
    // A SPARQL store: host, its dataset or repository if it has one, user
    // and auth, then the label and privacy mode.
    let store = "localhost\nkg\n\n\n\n\n";
    let plain_store = "localhost\n\n\n\n\n";
    // What the saved connection must be, as read back by the parser.
    type Expected = fn(&Kind) -> bool;
    let cases: &[(&str, &str, Expected)] = &[
        (
            "cockroachdb",
            postgres,
            |k| matches!(k, Kind::Postgres(p) if p.port == 26257),
        ),
        (
            "timescaledb",
            postgres,
            |k| matches!(k, Kind::Postgres(p) if p.port == 5432),
        ),
        (
            "supabase",
            postgres,
            |k| matches!(k, Kind::Postgres(p) if p.port == 5432),
        ),
        ("neon", postgres, |k| matches!(k, Kind::Postgres(p) if p.port == 5432)),
        (
            "alloydb",
            postgres,
            |k| matches!(k, Kind::Postgres(p) if p.port == 5432),
        ),
        (
            "greenplum",
            postgres,
            |k| matches!(k, Kind::Postgres(p) if p.port == 5432),
        ),
        (
            "paradedb",
            postgres,
            |k| matches!(k, Kind::Postgres(p) if p.port == 5432),
        ),
        ("pg", postgres, |k| matches!(k, Kind::Postgres(p) if p.port == 5432)),
        ("tidb", mysql, |k| matches!(k, Kind::Mysql(m) if m.port == 4000)),
        ("starrocks", mysql, |k| matches!(k, Kind::Mysql(m) if m.port == 9030)),
        ("doris", mysql, |k| matches!(k, Kind::Mysql(m) if m.port == 9030)),
        ("singlestore", mysql, |k| matches!(k, Kind::Mysql(m) if m.port == 3306)),
        ("planetscale", mysql, |k| matches!(k, Kind::Mysql(m) if m.port == 3306)),
        (
            "azuresql",
            azure,
            |k| matches!(k, Kind::Mssql(m) if m.auth == MssqlAuth::Entra),
        ),
        (
            "synapse",
            azure,
            |k| matches!(k, Kind::Mssql(m) if m.auth == MssqlAuth::Entra),
        ),
        // Fabric takes Entra ID only, so it is not even asked.
        (
            "fabric",
            "x.datawarehouse.fabric.microsoft.com\n\nshop\n\n\n\n\n\n\n",
            |k| matches!(k, Kind::Mssql(m) if m.auth == MssqlAuth::Entra),
        ),
        // A bare name is a MotherDuck database, not a local file.
        (
            "motherduck",
            "sample_data\n\n\n",
            |k| matches!(k, Kind::DuckDb { path } if path.as_os_str() == "md:sample_data"),
        ),
        (
            "keydb",
            "localhost\n\n\n\n\n\n\n\n\n\n",
            |k| matches!(k, Kind::Redis(r) if r.flavor == RedisFlavor::Redis && r.port == 6379),
        ),
        (
            "fuseki",
            store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::Fuseki && s.endpoint.ends_with("/kg/sparql")),
        ),
        (
            "jena",
            store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::Fuseki),
        ),
        (
            "graphdb",
            store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::GraphDb && s.endpoint.ends_with("/repositories/kg")),
        ),
        (
            "stardog",
            store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::Stardog && s.endpoint.ends_with("/kg/query")),
        ),
        (
            "allegrograph",
            store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::AllegroGraph && s.port == Some(10035)),
        ),
        (
            "virtuoso",
            plain_store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::Virtuoso && s.port == Some(8890)),
        ),
        (
            "qlever",
            plain_store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::QLever),
        ),
        (
            "oxigraph",
            plain_store,
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::Oxigraph),
        ),
        // Neptune signs with IAM unless told not to, so it asks for AWS's region.
        (
            "neptune-sparql",
            "db.cluster-x.us-east-1.neptune.amazonaws.com\n\n\nus-east-1\n\n\n\n",
            |k| matches!(k, Kind::Sparql(s) if s.flavor == SparqlFlavor::Neptune && s.iam && s.region.as_deref() == Some("us-east-1")),
        ),
        // Presto keeps Presto's headers.
        (
            "presto",
            "https://presto.example.com\n\n\n\n\n\n\n\n\n",
            |k| matches!(k, Kind::Trino(t) if t.presto_headers),
        ),
        (
            "trino",
            "https://trino.example.com\n\n\n\n\n\n\n\n\n",
            |k| matches!(k, Kind::Trino(t) if !t.presto_headers),
        ),
        (
            "influx",
            "http://localhost:8086\n2\n\n\n\n\n\n",
            |k| matches!(k, Kind::InfluxDb(i) if i.version == InfluxVersion::V2),
        ),
        (
            "victoria-metrics",
            "http://localhost:8428\n\n\n\n\n\n",
            |k| matches!(k, Kind::Prometheus(p) if p.flavor == PromFlavor::VictoriaMetrics),
        ),
        ("n1ql", "cb.example.com\n\n\n\n\n\n\n", |k| {
            matches!(k, Kind::Couchbase(_))
        }),
    ];
    for (n, (typed, answers, expected)) in cases.iter().enumerate() {
        let name = format!("c{n}");
        let out = call(cfg.clone(), &["add", &name], &format!("{typed}\n{answers}"))
            .unwrap_or_else(|error| panic!("{typed}: {error}"));
        assert!(out.contains(&format!("type = {typed}\n")), "{typed}: {out}");
        let kind = saved(&cfg, &name);
        assert!(expected(&kind), "{typed}: {kind:?}");
    }
}

/// `--type` takes the aliases the wizard takes, `n1ql` and `pg` among them.
#[test]
fn type_flags_take_the_wizards_aliases() {
    let dir = Dir::new("cfg-cli-aliases");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    for (name, args) in [
        ("cb", &["--type", "n1ql", "--host", "cb.example.com"][..]),
        (
            "pg",
            &["--type", "pg", "--host", "db.example.com", "--database", "shop"][..],
        ),
    ] {
        let mut argv = vec!["add", name];
        argv.extend_from_slice(args);
        call(cfg.clone(), &argv, "").unwrap_or_else(|error| panic!("{name}: {error}"));
    }
    assert!(matches!(saved(&cfg, "cb"), gridpnt::config::Kind::Couchbase(_)));
    assert!(matches!(saved(&cfg, "pg"), gridpnt::config::Kind::Postgres(_)));
}

/// Every setting has a `config add` flag, and what it writes is read back
/// as the database's own setting.
#[test]
fn every_setting_has_a_config_add_flag() {
    use gridpnt::config::{IcebergAuth, InfluxVersion, Kind, MonitorTarget};
    let dir = Dir::new("cfg-cli-new-flags");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let add = |name: &str, flags: &[&str]| {
        let mut argv = vec!["add", name];
        argv.extend_from_slice(flags);
        call(cfg.clone(), &argv, "").unwrap_or_else(|error| panic!("{name}: {error}"));
        saved(&cfg, name)
    };

    let Kind::AzureMonitor(logs) = add(
        "logs",
        &[
            "--type",
            "azuremonitor",
            "--workspace",
            "0000-1111",
            "--timespan",
            "P1D",
        ],
    ) else {
        panic!("not Azure Monitor")
    };
    assert_eq!(logs.target, MonitorTarget::Workspace("0000-1111".into()));
    assert_eq!(logs.timespan.as_deref(), Some("P1D"));
    let Kind::AzureMonitor(web) = add("web", &["--type", "appinsights", "--app", "abc-123"]) else {
        panic!("not Application Insights")
    };
    assert_eq!(web.target, MonitorTarget::App("abc-123".into()));

    let Kind::Iceberg(ice) = add(
        "ice",
        &[
            "--type",
            "iceberg",
            "--uri",
            "https://catalog.example.com/api/catalog",
            "--warehouse",
            "analytics",
            "--client-id",
            "reader",
            "--oauth2-server-uri",
            "https://login.example.com/token",
            // Underscores work as well as hyphens.
            "--oauth2_scope",
            "PRINCIPAL_ROLE:reader",
            "--name",
            "lake",
        ],
    ) else {
        panic!("not Iceberg")
    };
    assert_eq!(ice.name.as_deref(), Some("lake"));
    let IcebergAuth::OAuth2 { server_uri, scope, .. } = ice.auth else {
        panic!("not OAuth2")
    };
    assert_eq!(server_uri.as_deref(), Some("https://login.example.com/token"));
    assert_eq!(scope.as_deref(), Some("PRINCIPAL_ROLE:reader"));

    let Kind::DuckLake(lake) = add(
        "lake",
        &[
            "--type",
            "ducklake",
            "--catalog",
            "/data/meta.ducklake",
            "--name",
            "sales",
        ],
    ) else {
        panic!("not DuckLake")
    };
    assert_eq!(lake.name.as_deref(), Some("sales"));

    let Kind::Trino(trino) = add(
        "gateway",
        &[
            "--type",
            "trino",
            "--host",
            "https://presto.example.com",
            "--protocol",
            "presto",
        ],
    ) else {
        panic!("not Trino")
    };
    assert!(trino.presto_headers);

    // `--type influxdb` alone is version 1; `--version` says otherwise.
    let Kind::InfluxDb(v1) = add("m1", &["--type", "influxdb", "--host", "localhost"]) else {
        panic!("not InfluxDB")
    };
    assert_eq!((v1.version, v1.sql), (InfluxVersion::V1, false));
    let Kind::InfluxDb(v3) = add(
        "m3",
        &[
            "--type",
            "influxdb",
            "--host",
            "localhost",
            "--version",
            "3",
            "--database",
            "telegraf",
            "--language",
            "influxql",
        ],
    ) else {
        panic!("not InfluxDB")
    };
    assert_eq!((v3.version, v3.sql), (InfluxVersion::V3, false));

    let Kind::Redis(cache) = add(
        "cache",
        &[
            "--type",
            "redis",
            "--host",
            "rediss://my-cache.serverless.use1.cache.amazonaws.com",
            "--user",
            "app",
            "--auth",
            "elasticache",
            "--cache-name",
            "my-cache",
            "--serverless",
            "on",
        ],
    ) else {
        panic!("not Redis")
    };
    assert!(cache.serverless);

    let Kind::Access { tools, .. } = add(
        "shop",
        &[
            "--type",
            "access",
            "--path",
            "/data/shop.accdb",
            "--mdbtools",
            "/opt/mdbtools/bin",
        ],
    ) else {
        panic!("not Access")
    };
    assert_eq!(tools, Some(PathBuf::from("/opt/mdbtools/bin")));

    // Spanner's dialect, which the language server needs before it connects.
    let Kind::Spanner(ledger) = add(
        "ledger",
        &[
            "--type",
            "spanner",
            "--instance",
            "main",
            "--database",
            "ledger",
            "--dialect",
            "postgresql",
        ],
    ) else {
        panic!("not Spanner")
    };
    assert!(ledger.postgres);

    // Nothing is left to `gridpnt config edit` alone.
    let help = call(cfg, &["--help"], "").unwrap();
    assert!(!help.contains("no flag"), "{help}");
}

/// The hints printed after saving name every way a database takes a
/// credential: API keys and tokens, and each cloud login.
#[test]
fn auth_hints_name_every_credential() {
    let dir = Dir::new("cfg-cli-hints");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let hint = |name: &str, flags: &[&str]| {
        let mut argv = vec!["add", name];
        argv.extend_from_slice(flags);
        let out = call(cfg.clone(), &argv, "").unwrap_or_else(|error| panic!("{name}: {error}"));
        out.lines()
            .find_map(|line| line.strip_prefix("Auth hint: "))
            .unwrap_or_else(|| panic!("{name}: no hint in {out}"))
            .to_string()
    };
    let search = hint("search", &["--type", "opensearch", "--host", "search.example.com"]);
    assert!(search.contains("OPENSEARCH_API_KEY"), "{search}");
    let couch = hint("couch", &["--type", "couchdb", "--host", "couch.example.com"]);
    assert!(couch.contains("COUCHDB_TOKEN"), "{couch}");
    let couchbase = hint("travel", &["--type", "couchbase", "--host", "cb.example.com"]);
    assert!(couchbase.contains("COUCHBASE_TOKEN"), "{couchbase}");
    let pg = hint(
        "pg",
        &["--type", "postgres", "--host", "db.example.com", "--database", "app"],
    );
    assert!(
        pg.contains("PGPASSWORD") && pg.contains("gcloud") && pg.contains("dsql"),
        "{pg}"
    );
    let dsql = hint("dsql", &["--type", "dsql", "--host", "abc.dsql.us-east-1.on.aws"]);
    assert!(dsql.contains("aws dsql") && dsql.contains("PGPASSWORD"), "{dsql}");
    let mysql = hint("my", &["--type", "mysql", "--host", "db.example.com"]);
    assert!(mysql.contains("MYSQL_PWD") && mysql.contains("gcloud"), "{mysql}");
    let rds = hint(
        "rds",
        &[
            "--type",
            "mysql",
            "--host",
            "db.example.com",
            "--user",
            "app",
            "--auth",
            "aws",
        ],
    );
    assert!(rds.contains("MYSQL_PWD") && !rds.contains("PGPASSWORD"), "{rds}");
}

/// Like `call`, from a script or an agent's shell: nobody at a terminal.
fn call_away(cfg: PathBuf, argv: &[&str]) -> Result<String, String> {
    let mut input = Cursor::new(&b""[..]);
    let mut out = Vec::new();
    run_at(&args(argv), Some(cfg), &mut input, &mut out, false)?;
    Ok(String::from_utf8(out).unwrap())
}

/// The command the parser names for a setting `allow` replaced works on a
/// file that still has it: `--allow` takes its place, with the name typed
/// as for any grant (D-056, convention A17).
#[test]
fn the_named_fix_for_a_replaced_setting_works() {
    let dir = Dir::new("cfg-cli-replaced");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    fs::write(&cfg, "[shop]\ntype = sqlite\npath = shop.db\nagent_privacy = off\n").unwrap();
    let err = call_away(cfg.clone(), &["set", "shop", "--allow", "content"]).unwrap_err();
    assert!(err.contains("type the connection's name"), "{err}");
    call(cfg.clone(), &["set", "shop", "--allow", "content"], "shop\n").unwrap();
    let saved = fs::read_to_string(&cfg).unwrap();
    assert!(
        saved.contains("allow = content") && !saved.contains("agent_privacy"),
        "{saved}"
    );
}

/// `config set` changes only the settings given, a change that gives an
/// agent more needs the connection's name typed at a terminal, `remove`
/// asks or takes `--yes`, `check` takes a name, `list` shows every agent
/// setting, and the old command names say what replaced them. (IFACE-009)
#[test]
fn set_merges_and_agent_grants_need_the_name_typed() {
    let dir = Dir::new("cfg-cli-set");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");

    call_away(
        cfg.clone(),
        &["set", "shop", "--type", "sqlite", "--path", "shop.db", "--env", "dev"],
    )
    .unwrap();
    call_away(cfg.clone(), &["set", "shop", "--env", "prod"]).unwrap();
    let shown = call(cfg.clone(), &["show", "shop"], "").unwrap();
    assert!(
        shown.contains("path = shop.db") && shown.contains("env = prod"),
        "{shown}"
    );
    assert!(!shown.contains("env = dev"), "{shown}");

    // A new type replaces the connection, and only with --force.
    let err = call_away(cfg.clone(), &["set", "shop", "--type", "duckdb"]).unwrap_err();
    assert!(err.contains("--force"), "{err}");

    // No power is allowed until the person says so.
    let listed = call(cfg.clone(), &["list"], "").unwrap();
    assert!(listed.contains("allow=none"), "{listed}");

    // Allowing an agent more: refused away from a terminal, asked at one.
    let err = call_away(cfg.clone(), &["set", "shop", "--allow", "content"]).unwrap_err();
    assert!(
        err.contains("at a terminal") && err.contains("type the connection's name"),
        "{err}"
    );
    let err = call(cfg.clone(), &["set", "shop", "--allow", "content"], "yes\n").unwrap_err();
    assert!(err.contains("did not match"), "{err}");
    assert!(!fs::read_to_string(&cfg).unwrap().contains("allow"));
    let out = call(cfg.clone(), &["set", "shop", "--allow=content,queries"], "shop\n").unwrap();
    assert!(out.contains("Type the connection's name"), "{out}");
    assert!(fs::read_to_string(&cfg).unwrap().contains("allow = content queries"));
    // --allow states the whole list, so taking a power back needs nothing.
    call_away(cfg.clone(), &["set", "shop", "--allow", "queries"]).unwrap();
    let listed = call(cfg.clone(), &["list"], "").unwrap();
    assert!(listed.contains("allow=queries"), "{listed}");
    let err = call_away(cfg.clone(), &["set", "shop", "--allow", "queries,spend"]).unwrap_err();
    assert!(err.contains("spend"), "{err}");
    // The allowance belongs to what the connection points at: pointing an
    // allowed connection elsewhere needs the name typed, as a grant does.
    let err = call_away(cfg.clone(), &["set", "shop", "--path", "other.db"]).unwrap_err();
    assert!(err.contains("type the connection's name"), "{err}");
    assert!(fs::read_to_string(&cfg).unwrap().contains("path = shop.db"));
    call(cfg.clone(), &["set", "shop", "--path", "other.db"], "shop\n").unwrap();
    assert!(fs::read_to_string(&cfg).unwrap().contains("path = other.db"));
    // So does giving it a proxy, which sees where every request goes.
    let err = call_away(cfg.clone(), &["set", "shop", "--proxy", "http://127.0.0.1:3128"]).unwrap_err();
    assert!(err.contains("type the connection's name"), "{err}");
    assert!(!fs::read_to_string(&cfg).unwrap().contains("proxy"));
    call(
        cfg.clone(),
        &["set", "shop", "--proxy", "http://127.0.0.1:3128"],
        "shop\n",
    )
    .unwrap();
    assert!(
        fs::read_to_string(&cfg)
            .unwrap()
            .contains("proxy = http://127.0.0.1:3128")
    );
    // A change that keeps where it points needs nothing.
    call_away(cfg.clone(), &["set", "shop", "--env", "dev"]).unwrap();
    call_away(cfg.clone(), &["set", "shop", "--allow", "none"]).unwrap();
    assert!(call(cfg.clone(), &["list"], "").unwrap().contains("allow=none"));
    // With nothing allowed, moving it needs nothing either.
    call_away(cfg.clone(), &["set", "shop", "--path", "shop.db"]).unwrap();

    // Turning certificate checks off weakens a protection: on a connection
    // with an allowance it needs the name typed, as a grant does (DIST-003).
    call_away(
        cfg.clone(),
        &[
            "set",
            "lake",
            "--type",
            "postgres",
            "--host",
            "db.example",
            "--database",
            "app",
        ],
    )
    .unwrap();
    call(cfg.clone(), &["set", "lake", "--allow", "queries"], "lake\n").unwrap();
    let err = call_away(cfg.clone(), &["set", "lake", "--trust-server-certificate", "on"]).unwrap_err();
    assert!(err.contains("type the connection's name"), "{err}");
    assert!(!fs::read_to_string(&cfg).unwrap().contains("trust_server_certificate"));
    call(
        cfg.clone(),
        &["set", "lake", "--trust-server-certificate", "on"],
        "lake\n",
    )
    .unwrap();
    assert!(
        fs::read_to_string(&cfg)
            .unwrap()
            .contains("trust_server_certificate = on")
    );

    // Whole statements in the audit log: only at a terminal, name typed.
    let err = call_away(cfg.clone(), &["set", "lake", "--audit-statements", "full"]).unwrap_err();
    assert!(err.contains("type the connection's name"), "{err}");
    assert!(!fs::read_to_string(&cfg).unwrap().contains("audit_statements"));
    call(cfg.clone(), &["set", "lake", "--audit-statements", "full"], "lake\n").unwrap();
    assert!(fs::read_to_string(&cfg).unwrap().contains("audit_statements = full"));
    // Back to placeholders needs nothing.
    call_away(cfg.clone(), &["set", "lake", "--audit-statements", "placeholders"]).unwrap();
    let err = call_away(cfg.clone(), &["set", "shop", "--allow", "everything"]).unwrap_err();
    assert!(err.contains("not a power"), "{err}");

    assert!(
        call(cfg.clone(), &["check", "shop"], "")
            .unwrap()
            .contains("OK: [shop]")
    );
    assert!(call(cfg.clone(), &["check", "nobody"], "").is_err());

    // Without flags, set asks its questions only at a terminal.
    let err = call_away(cfg.clone(), &["set", "other"]).unwrap_err();
    assert!(err.starts_with("usage:"), "{err}");

    for (old, new) in [
        ("ls", "list"),
        ("rm", "remove"),
        ("delete", "remove"),
        ("validate", "check"),
        ("new", "set"),
    ] {
        let err = call(cfg.clone(), &[old], "").unwrap_err();
        assert!(
            err.starts_with("usage:") && err.contains(&format!("config {new}`")),
            "{old}: {err}"
        );
    }

    let err = call_away(cfg.clone(), &["remove", "shop"]).unwrap_err();
    assert!(err.contains("--yes"), "{err}");
    call_away(cfg.clone(), &["remove", "shop", "--yes"]).unwrap();
    assert!(!fs::read_to_string(&cfg).unwrap().contains("[shop]"));
}

/// `billed = off` says a connection bills nothing by the statement, which
/// lifts the spend gate for an agent, so it needs the name typed at a
/// terminal, as a grant does; turning it back on needs nothing.
/// (SAFE-008, IFACE-009, IFACE-015)
#[test]
fn billed_off_on_an_allowed_connection_needs_the_name_typed() {
    let dir = Dir::new("cfg-cli-billed");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let set = ["set", "cache", "--type", "redis", "--host", "cache.example.com"];
    call_away(cfg.clone(), &set).unwrap();
    // Nothing allowed: still the name typed (see
    // billed_off_needs_the_name_typed_even_with_nothing_allowed).
    call(cfg.clone(), &["set", "cache", "--billed", "off"], "cache\n").unwrap();
    assert!(fs::read_to_string(&cfg).unwrap().contains("billed = off"));
    call_away(cfg.clone(), &["set", "cache", "--billed", "on"]).unwrap();
    call(cfg.clone(), &["set", "cache", "--allow", "queries"], "cache\n").unwrap();

    let err = call_away(cfg.clone(), &["set", "cache", "--billed", "off"]).unwrap_err();
    assert!(
        err.contains("at a terminal") && err.contains("type the connection's name"),
        "{err}"
    );
    assert!(fs::read_to_string(&cfg).unwrap().contains("billed = on"));
    let err = call(cfg.clone(), &["set", "cache", "--billed", "off"], "nope\n").unwrap_err();
    assert!(err.contains("did not match"), "{err}");
    let out = call(cfg.clone(), &["set", "cache", "--billed", "off"], "cache\n").unwrap();
    assert!(out.contains("Type the connection's name"), "{out}");
    assert!(fs::read_to_string(&cfg).unwrap().contains("billed = off"));
    // Back on needs nothing; a bad value is refused.
    call_away(cfg.clone(), &["set", "cache", "--billed", "on"]).unwrap();
    assert!(call_away(cfg.clone(), &["set", "cache", "--billed", "maybe"]).is_err());
}

/// Any change that lowers the spend gate on an allowed connection needs
/// its name typed at a terminal: `on` to unset (which leaves an unrecognised
/// host gated for an agent alone and a private one not at all), `on` to
/// `off`, and unset to `off`; through `config set` and through `config
/// edit` alike. Raising it needs nothing. (SAFE-008, IFACE-009, IFACE-015)
#[test]
fn lowering_the_spend_gate_on_an_allowed_connection_needs_the_name_typed() {
    let dir = Dir::new("cfg-cli-billed-lower");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let set = [
        "set", "cache", "--type", "redis", "--host", "10.0.0.6", "--billed", "on",
    ];
    call_away(cfg.clone(), &set).unwrap();
    call(cfg.clone(), &["set", "cache", "--allow", "queries"], "cache\n").unwrap();

    // on -> unset, away from a terminal and with the wrong name.
    let err = call_away(cfg.clone(), &["set", "cache", "--billed="]).unwrap_err();
    assert!(
        err.contains("at a terminal") && err.contains("type the connection's name"),
        "{err}"
    );
    assert!(fs::read_to_string(&cfg).unwrap().contains("billed = on"));
    let err = call(cfg.clone(), &["set", "cache", "--billed="], "nope\n").unwrap_err();
    assert!(err.contains("did not match"), "{err}");
    assert!(fs::read_to_string(&cfg).unwrap().contains("billed = on"));
    let out = call(cfg.clone(), &["set", "cache", "--billed="], "cache\n").unwrap();
    assert!(out.contains("Type the connection's name"), "{out}");
    assert!(!fs::read_to_string(&cfg).unwrap().contains("billed = on"));

    // unset -> on needs nothing; on -> off needs the name.
    call_away(cfg.clone(), &["set", "cache", "--billed", "on"]).unwrap();
    assert!(call_away(cfg.clone(), &["set", "cache", "--billed", "off"]).is_err());
    call(cfg.clone(), &["set", "cache", "--billed", "off"], "cache\n").unwrap();
    // off -> unset and off -> on raise it: nothing typed.
    call_away(cfg.clone(), &["set", "cache", "--billed="]).unwrap();
    call_away(cfg.clone(), &["set", "cache", "--billed", "on"]).unwrap();

    // Through `config edit`: an "editor" that takes `billed = on` away.
    let config_dir = dir.0.join("gridpnt");
    fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("connections.ini");
    let gated = "[cache]\ntype = redis\nhost = 10.0.0.6\nallow = queries\nbilled = on\n";
    fs::write(&path, gated).unwrap();
    let edited = dir.0.join("edited.ini");
    fs::write(&edited, gated.replace("billed = on\n", "")).unwrap();
    let editor = stand_in_editor(&dir.0, &edited);
    let mut command = Command::new(env!("CARGO_BIN_EXE_gridpnt"));
    isolated(&mut command, &dir.0);
    let result = command
        .args(["config", "edit"])
        .env("VISUAL", &editor)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!result.status.success(), "the gate was lowered unasked");
    let refused = String::from_utf8_lossy(&result.stderr);
    assert!(refused.contains("type the connection's name"), "{refused}");
    assert_eq!(fs::read_to_string(&path).unwrap(), gated);
}

/// `billed = on` only adds a gate, so it needs no name typed even on an
/// allowed connection, and `config list` shows `billed=on` or `billed=off`
/// where either is set, and nothing where neither is. (SAFE-008)
#[test]
fn billed_on_needs_nothing_typed_and_config_list_shows_it() {
    let dir = Dir::new("cfg-cli-billed-on");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    call_away(
        cfg.clone(),
        &[
            "set",
            "warehouse",
            "--type",
            "postgres",
            "--host",
            "10.0.0.5",
            "--database",
            "app",
        ],
    )
    .unwrap();
    call(cfg.clone(), &["set", "warehouse", "--allow", "queries"], "warehouse\n").unwrap();
    let listed = call(cfg.clone(), &["list"], "").unwrap();
    assert!(!listed.contains("billed="), "{listed}");
    call_away(cfg.clone(), &["set", "warehouse", "--billed", "on"]).unwrap();
    assert!(fs::read_to_string(&cfg).unwrap().contains("billed = on"));
    let listed = call(cfg.clone(), &["list"], "").unwrap();
    assert!(listed.contains("billed=on"), "{listed}");
    call(cfg.clone(), &["set", "warehouse", "--billed", "off"], "warehouse\n").unwrap();
    let listed = call(cfg.clone(), &["list"], "").unwrap();
    assert!(listed.contains("billed=off"), "{listed}");
}

/// A stand-in editor in `dir`'s own `bin` folder that replaces the file it
/// is given with `edited`. It runs nothing of the person's: a `.cmd` using
/// cmd's own `copy` on Windows, `/bin/cp` named in full elsewhere.
fn stand_in_editor(dir: &Path, edited: &Path) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    if cfg!(windows) {
        let script = bin.join("editor.cmd");
        fs::write(&script, format!("@copy /y \"{}\" \"%~1\" >nul\r\n", edited.display())).unwrap();
        script
    } else {
        let script = bin.join("editor");
        fs::write(&script, format!("#!/bin/sh\n/bin/cp '{}' \"$1\"\n", edited.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        }
        script
    }
}

/// `command` with PATH holding only `dir`'s `bin` folder, which is also
/// all a test build of gridpnt may start (src/host_program.rs), and every
/// folder a program reads settings from inside `dir`.
fn isolated(command: &mut Command, dir: &Path) {
    command
        .env("PATH", dir.join("bin"))
        .env("GRIDPNT_TEST_STANDINS", dir.join("bin"))
        .env("GRIDPNT_TEST_OWN_HOME", dir);
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
    ] {
        command.env(key, dir);
    }
    command.env_remove("GRIDPNT_HOME").env_remove("EDITOR");
}

/// A `config edit` that leaves a valid file saves it, replacing the old
/// one, and says it checked it (IFACE-009).
#[test]
fn a_valid_edit_is_saved() {
    let dir = Dir::new("editor-saved");
    let config_dir = dir.0.join("gridpnt");
    fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("connections.ini");
    fs::write(&path, "[shop]\ntype = sqlite\npath = shop.db\n").unwrap();
    let edited_text = "[shop]\ntype = sqlite\npath = shop.db\nenv = dev\n\n[books]\ntype = sqlite\npath = books.db\n";
    let edited = dir.0.join("edited.ini");
    fs::write(&edited, edited_text).unwrap();
    let editor = stand_in_editor(&dir.0, &edited);
    let mut command = Command::new(env!("CARGO_BIN_EXE_gridpnt"));
    isolated(&mut command, &dir.0);
    let result = command
        .args(["config", "edit"])
        .env("VISUAL", &editor)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(fs::read_to_string(&path).unwrap(), edited_text);
    assert!(String::from_utf8_lossy(&result.stdout).contains("2 connection"));
    // The draft is gone; only the file itself is left.
    assert_eq!(fs::read_dir(&config_dir).unwrap().count(), 1);
}

/// `config set NAME` with no flags asks its questions at a terminal, and
/// away from one says it would (IFACE-009).
#[test]
fn set_with_only_a_name_asks_at_a_terminal() {
    let dir = Dir::new("cfg-cli-set-asks");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let ask = |terminal: bool, answers: &str| {
        let mut input = Cursor::new(answers.as_bytes());
        let mut out = Vec::new();
        let done = run_at(
            &args(&["set", "shop"]),
            Some(cfg.clone()),
            &mut input,
            &mut out,
            terminal,
        );
        (done, String::from_utf8(out).unwrap())
    };
    let (refused, _) = ask(false, "");
    assert!(refused.unwrap_err().contains("asks its questions at a terminal"));
    assert!(!cfg.exists());

    // type, path, then env, write and allow left as they are.
    let (done, asked) = ask(true, "sqlite\nshop.db\n\n\n\n");
    done.unwrap();
    assert!(asked.contains("Path to SQLite database file"), "{asked}");
    assert!(asked.contains("Saved [shop]"), "{asked}");
    let saved = fs::read_to_string(&cfg).unwrap();
    assert!(saved.contains("[shop]") && saved.contains("path = shop.db"), "{saved}");
}

/// `config edit` at a terminal: an edit that allows an agent more is saved
/// once the connection's name is typed, and not otherwise (IFACE-009). The
/// editor comes from `VISUAL`, so the test runs itself again as a child
/// process with it set.
#[test]
fn a_widening_edit_is_saved_once_the_name_is_typed_at_a_terminal() {
    const CHILD: &str = "GRIDPNT_TEST_EDIT_CHILD";
    // The child is told the parent's folder.
    let dir = match std::env::var_os(CHILD) {
        Some(dir) => PathBuf::from(dir),
        None => std::env::temp_dir().join(format!("gridpnt-cfg-edit-terminal-{}", std::process::id())),
    };
    let path = dir.join("connections.ini");
    let clean = "[shop]\ntype = sqlite\npath = shop.db\n";
    let widened = format!("{clean}allow = queries\n");
    let edited = dir.join("edited.ini");
    if std::env::var_os(CHILD).is_none() {
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(&edited, &widened).unwrap();
        let editor = stand_in_editor(&dir, &edited);
        let mut command = Command::new(std::env::current_exe().unwrap());
        isolated(&mut command, &dir);
        let out = command
            .args([
                "a_widening_edit_is_saved_once_the_name_is_typed_at_a_terminal",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, &dir)
            .env("VISUAL", editor)
            .output()
            .unwrap();
        let _ = fs::remove_dir_all(&dir);
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    // As if typed at a terminal.
    let edit = |typed: &str| {
        let mut input = Cursor::new(typed.as_bytes().to_vec());
        let mut out = Vec::new();
        let done = run_at(&args(&["edit"]), Some(path.clone()), &mut input, &mut out, true);
        (done, String::from_utf8(out).unwrap())
    };
    fs::write(&path, clean).unwrap();
    let (done, asked) = edit("not-shop\n");
    assert!(done.unwrap_err().contains("did not match"));
    assert!(asked.contains("Type the connection's name"), "{asked}");
    assert_eq!(fs::read_to_string(&path).unwrap(), clean, "nothing saved");

    let (done, asked) = edit("shop\n");
    done.unwrap_or_else(|e| panic!("{e}: {asked}"));
    assert_eq!(fs::read_to_string(&path).unwrap(), widened);
}

/// `billed = off` takes the spend gate away, so a script must not be able
/// to set it ahead of a grant the person later types: it needs the person
/// at a terminal, the connection's name typed, whatever the connection
/// allows, on a new connection as on one already saved. (SAFE-008,
/// IFACE-009)
#[test]
fn billed_off_needs_the_name_typed_even_with_nothing_allowed() {
    let dir = Dir::new("cfg-cli-billed-off-unallowed");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let set = ["set", "cache", "--type", "redis", "--host", "cache.example.com"];
    call_away(cfg.clone(), &set).unwrap();
    assert!(!fs::read_to_string(&cfg).unwrap().contains("allow"));

    let err = call_away(cfg.clone(), &["set", "cache", "--billed", "off"]).unwrap_err();
    assert!(
        err.contains("at a terminal") && err.contains("type the connection's name"),
        "{err}"
    );
    assert!(!fs::read_to_string(&cfg).unwrap().contains("billed"));
    // A new connection made away from a terminal cannot start off either.
    let new = [
        "set",
        "other",
        "--type",
        "redis",
        "--host",
        "x.example.com",
        "--billed",
        "off",
    ];
    assert!(call_away(cfg.clone(), &new).is_err());
    assert!(!fs::read_to_string(&cfg).unwrap().contains("[other]"));
    // The wrong name is refused; the right one saves it.
    let err = call(cfg.clone(), &["set", "cache", "--billed", "off"], "nope\n").unwrap_err();
    assert!(err.contains("did not match"), "{err}");
    let out = call(cfg.clone(), &["set", "cache", "--billed", "off"], "cache\n").unwrap();
    assert!(out.contains("Type the connection's name"), "{out}");
    assert!(fs::read_to_string(&cfg).unwrap().contains("billed = off"));
    // Saving other settings while it stays off asks nothing more.
    call_away(cfg.clone(), &["set", "cache", "--env", "dev"]).unwrap();
}

/// The person granting powers sees the connection's billed setting in the
/// prompt, so a `billed = off` set earlier is not granted past unseen.
/// (SAFE-008, IFACE-009)
#[test]
fn the_grant_prompt_shows_the_billed_setting() {
    let dir = Dir::new("cfg-cli-grant-billed");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let set = ["set", "cache", "--type", "redis", "--host", "cache.example.com"];
    call_away(cfg.clone(), &set).unwrap();
    let out = call(cfg.clone(), &["set", "cache", "--allow", "content"], "cache\n").unwrap();
    assert!(out.contains("billed unset"), "{out}");
    call(cfg.clone(), &["set", "cache", "--billed", "off"], "cache\n").unwrap();
    let out = call(cfg.clone(), &["set", "cache", "--allow", "content,queries"], "cache\n").unwrap();
    assert!(out.contains("billed = off"), "{out}");
    // Away from a terminal, the refusal says it too.
    let err = call_away(cfg.clone(), &["set", "cache", "--allow", "content,queries,spend"]).unwrap_err();
    assert!(err.contains("billed = off"), "{err}");
}
