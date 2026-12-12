//! Rules that hold for all of gridpnt rather than for one feature: what it
//! depends on, what it never contains, and what it never lets be set.
//! Each test fails the moment a change breaks its rule.

use std::collections::BTreeSet;
use std::path::Path;

/// Every crate gridpnt depends on directly, in any `[dependencies]` table of
/// Cargo.toml. Each has a written record of what it does and why it is not
/// written in-house (ENG-002); adding a crate means writing that record
/// first, then adding its name here.
const RECORDED: [&str; 13] = [
    "cross-krb5",
    "getrandom",
    "ratatui",
    "ring",
    "rusqlite",
    "rustls",
    "rustls-pki-types",
    "rustls-platform-verifier",
    "serde",
    "serde_json",
    "sha2",
    "unicode-width",
    "ureq",
];

/// The crate names in every dependency table of Cargo.toml.
fn direct_dependencies() -> BTreeSet<String> {
    dependency_names(&std::fs::read_to_string("Cargo.toml").unwrap())
}

/// The crate names a manifest depends on: each `name = ...` line in a
/// `[dependencies]`-like table (also under `[target.'cfg(...)'...]`), and
/// each `[dependencies.name]` table of its own.
fn dependency_names(manifest: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_dependencies = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            let table = line.trim_start_matches('[').trim_end_matches(']');
            in_dependencies = table.ends_with("dependencies");
            if let Some((_, name)) = table.rsplit_once("dependencies.") {
                names.insert(name.trim_matches('"').to_string());
            }
            continue;
        }
        if in_dependencies && let Some((name, _)) = line.split_once('=') {
            let name = name.trim();
            if !name.is_empty() && !name.starts_with('#') {
                names.insert(name.to_string());
            }
        }
    }
    names
}

/// Every way Cargo.toml can name a dependency is read.
#[test]
fn every_form_of_dependency_table_is_read() {
    let manifest = "[package]\nname = \"x\"\n\
        [dependencies]\nplain = \"1\"\n\
        [dependencies.own_table]\nversion = \"1\"\n\
        [target.'cfg(windows)'.dependencies]\nwindows_only = \"1\"\n\
        [target.'cfg(unix)'.dependencies.unix_table]\nversion = \"1\"\n\
        [dev-dependencies]\nfor_tests = \"1\"\n";
    let names: Vec<String> = dependency_names(manifest).into_iter().collect();
    assert_eq!(names, ["for_tests", "own_table", "plain", "unix_table", "windows_only"]);
}

/// A crate added to Cargo.toml without its record fails here (ENG-002).
#[test]
fn every_dependency_is_recorded() {
    let recorded: BTreeSet<String> = RECORDED.iter().map(|s| s.to_string()).collect();
    let used = direct_dependencies();
    let unrecorded: Vec<_> = used.difference(&recorded).collect();
    let gone: Vec<_> = recorded.difference(&used).collect();
    assert!(
        unrecorded.is_empty() && gone.is_empty(),
        "Cargo.toml adds {unrecorded:?} without a written record, or no longer uses {gone:?}; \
         record a dependency (what it does, why not in-house) before adding it here"
    );
}

/// Where the private requirements sit beside the code, every dependency has
/// its row in their dependency record too (ENG-002). In CI they are absent,
/// and the list above stands in for them.
#[test]
fn every_dependency_has_its_row_in_the_record() {
    let record = Path::new("spec/dependencies.md");
    let Ok(text) = std::fs::read_to_string(record) else {
        return;
    };
    let missing: Vec<_> = direct_dependencies()
        .into_iter()
        .filter(|name| !text.contains(&format!("`{name}`")))
        .collect();
    assert!(missing.is_empty(), "{} has no row for {missing:?}", record.display());
}

/// Every package in the build, from Cargo.lock.
fn locked_packages() -> Vec<String> {
    let lock = std::fs::read_to_string("Cargo.lock").unwrap();
    lock.lines()
        .filter_map(|line| line.strip_prefix("name = \""))
        .map(|name| name.trim_end_matches('"').to_string())
        .collect()
}

/// Nothing in the build reports usage anywhere (ENG-008), and nothing in it
/// talks to a language model (AGENT-009): no such crate among all of
/// Cargo.lock's packages, and no such service's address in the source.
#[test]
fn no_telemetry_and_no_model_client_in_the_build() {
    const TELEMETRY: [&str; 12] = [
        "sentry",
        "opentelemetry",
        "tracing-opentelemetry",
        "posthog",
        "segment",
        "mixpanel",
        "amplitude",
        "datadog",
        "newrelic",
        "honeycomb",
        "rudderanalytics",
        "metrics-exporter",
    ];
    const MODEL: [&str; 12] = [
        "openai",
        "async-openai",
        "anthropic",
        "ollama",
        "genai",
        "rig-core",
        "langchain",
        "llm",
        "mistralai",
        "gemini",
        "candle",
        "llama",
    ];
    let found: Vec<_> = locked_packages()
        .into_iter()
        .filter(|package| {
            TELEMETRY.iter().chain(MODEL.iter()).any(|word| {
                package == word || package.starts_with(&format!("{word}-")) || package.starts_with(&format!("{word}_"))
            })
        })
        .collect();
    assert!(found.is_empty(), "the build holds {found:?}");

    const ADDRESSES: [&str; 10] = [
        "api.openai.com",
        "api.anthropic.com",
        "generativelanguage.googleapis.com",
        "api.mistral.ai",
        "localhost:11434",
        "sentry.io",
        "api.segment.io",
        "app.posthog.com",
        "api.mixpanel.com",
        "api2.amplitude.com",
    ];
    let mut hits = Vec::new();
    let mut pending = vec![Path::new("src").to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for address in ADDRESSES {
                    if text.contains(address) {
                        hits.push(format!("{} names {address}", path.display()));
                    }
                }
            }
        }
    }
    assert!(hits.is_empty(), "{}", hits.join("\n"));
}

/// connections.ini says where a database is, how to reach it and how far
/// to trust an agent with it; colors.ini says only colours. Neither has a
/// setting for plugins or for changing how gridpnt behaves (ENG-003).
#[test]
fn no_setting_loads_plugins_or_changes_behaviour() {
    const BEHAVIOUR: [&str; 16] = [
        "plugin",
        "extension",
        "script",
        "hook",
        "keymap",
        "keybind",
        "bind",
        "macro",
        "alias",
        "command",
        "startup",
        "on_",
        "init",
        "row_limit",
        "page_size",
        "editor",
    ];
    let settings: Vec<&str> = gridpnt::config_cli::add_flags().iter().map(|(_, key)| *key).collect();
    let behaving: Vec<_> = settings
        .iter()
        .filter(|key| BEHAVIOUR.iter().any(|word| key.contains(word)))
        .collect();
    assert!(behaving.is_empty(), "settings that change behaviour: {behaving:?}");

    // colors.ini refuses any key but a theme or a colour slot, so no such
    // setting can be added there without this failing.
    for word in BEHAVIOUR {
        let text = format!("{word} = ./evil.so\n");
        assert!(
            gridpnt::tui::theme::parse_colors(&text).is_err(),
            "colors.ini accepts `{word}`"
        );
    }

    // A setting gridpnt does not know loads nothing: the connection holds
    // no trace of it.
    let ini = gridpnt::config::parse_ini("[shop]\ntype = sqlite\npath = shop.db\nplugin = ./evil.so\n");
    let connections = gridpnt::config::connections(&ini).unwrap();
    let shop = format!("{:?}", connections[0]);
    assert!(!shop.contains("evil"), "{shop}");
}

/// Every TLS connection gridpnt makes checks certificates against the
/// operating system's trust store, so a corporate root installed there is
/// trusted with no setting (DIST-003): each HTTP client's roots are the
/// platform verifier's, and each rustls configuration uses it unless the
/// person names a CA file for that connection.
#[test]
fn tls_trusts_the_operating_systems_store() {
    let mut problems = Vec::new();
    let mut pending = vec![Path::new("src").to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (number, line) in text.lines().enumerate() {
                if line.contains(".root_certs(") && !line.contains("RootCerts::PlatformVerifier") {
                    problems.push(format!("{}:{} sets other roots", path.display(), number + 1));
                }
            }
            // Certificate checks are off only where the person set
            // trust_server_certificate on that connection: the switch is
            // on the line or the `if` just above it.
            let lines: Vec<&str> = text.lines().collect();
            for (number, line) in lines.iter().enumerate() {
                if line.contains("disable_verification(") || line.contains(".dangerous()") {
                    let nearby = &lines[number.saturating_sub(3)..=number];
                    if !nearby.iter().any(|l| l.contains("trust_server_certificate")) {
                        problems.push(format!(
                            "{}:{} turns certificate checks off without trust_server_certificate",
                            path.display(),
                            number + 1
                        ));
                    }
                }
            }
            if text.contains("ClientConfig::builder") && !text.contains("with_platform_verifier") {
                problems.push(format!("{} builds TLS without the platform verifier", path.display()));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The public basics stay in place (ENG-007): a README showing the demo and
/// linking the install guide, which covers every platform released; the
/// licence, contributing guide and security policy; and a changelog that
/// follows semantic versioning, as the version does.
#[test]
fn the_public_basics_are_in_place() {
    let readme = std::fs::read_to_string("README.md").unwrap();
    assert!(readme.contains("](docs/demo.gif)") && Path::new("docs/demo.gif").exists());
    assert!(readme.contains("docs/install.md"));
    let install = std::fs::read_to_string("docs/install.md").unwrap();
    for platform in [
        "Linux, x86-64",
        "Linux, arm64",
        "macOS, Apple silicon",
        "macOS, Intel",
        "Windows, x86-64",
        "Windows, arm64",
    ] {
        assert!(install.contains(platform), "docs/install.md lacks {platform}");
    }
    for file in ["LICENSE", "CONTRIBUTING.md", "SECURITY.md"] {
        assert!(Path::new(file).exists(), "{file} is missing");
    }
    let changelog = std::fs::read_to_string("CHANGELOG.md").unwrap();
    assert!(changelog.contains("[Semantic Versioning](https://semver.org/)"));
    let version = env!("CARGO_PKG_VERSION");
    let parts: Vec<&str> = version.split(['.', '-']).collect();
    assert!(
        parts.len() >= 3 && parts[..3].iter().all(|p| p.parse::<u64>().is_ok()),
        "{version}"
    );
}

/// Every HTTP reply is read with a size limit (PERF-003): either an explicit
/// `with_config().limit(...)`, or ureq's own `read_to_string`/`read_json`,
/// which stop at 10 MB. An unlimited reader would let one reply grow memory
/// without bound.
#[test]
fn every_http_reply_is_read_with_a_size_limit() {
    let unlimited = [
        ".as_reader()",
        ".into_reader()",
        "with_config().reader()",
        "with_config().read_to_vec()",
    ];
    let mut problems = Vec::new();
    let mut pending = vec![Path::new("src").to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (number, line) in text.lines().enumerate() {
                if unlimited.iter().any(|reader| line.contains(reader)) {
                    problems.push(format!(
                        "{}:{} reads a reply without a limit",
                        path.display(),
                        number + 1
                    ));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Every file under `dir` whose name ends in `.rs`, with its text.
fn rust_sources(dir: &Path) -> Vec<(std::path::PathBuf, String)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(rust_sources(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            found.push((path, text));
        }
    }
    found
}

/// The mouse is never required: the interface never asks the terminal for
/// mouse events and handles none, so every function has to be on a key
/// (NAV-001).
#[test]
fn the_interface_never_takes_the_mouse() {
    let forbidden = ["EnableMouseCapture", "MouseEvent", "Event::Mouse", "mouse_capture"];
    for (path, text) in rust_sources(Path::new("src")) {
        for word in forbidden {
            assert!(
                !text.contains(word),
                "{} mentions {word}; gridpnt is driven by keys alone",
                path.display()
            );
        }
    }
}

/// Every `GRIDPNT_TEST_` variable a test build reads is read only under
/// `cfg(debug_assertions)`, and the release check in CI and in the release
/// workflow looks for every one of them in the release binary, so no
/// release takes a test's folder or home in place of the person's own
/// (IFACE-011).
#[test]
fn no_release_binary_reads_a_test_variable() {
    let mut names = BTreeSet::new();
    for (path, text) in rust_sources(Path::new("src")) {
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let Some(at) = line.find("\"GRIDPNT_TEST_") else {
                continue;
            };
            let name: String = line[at + 1..]
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || *c == '_')
                .collect();
            let guarded = lines[..i]
                .iter()
                .rev()
                .take(3)
                .any(|before| before.contains("#[cfg(debug_assertions)]"));
            assert!(
                guarded,
                "{}:{} reads {name} outside cfg(debug_assertions)",
                path.display(),
                i + 1
            );
            names.insert(name);
        }
    }
    assert!(
        names.contains("GRIDPNT_TEST_OWN_FOLDER") && names.contains("GRIDPNT_TEST_OWN_HOME"),
        "{names:?}"
    );
    for workflow in [".github/workflows/ci.yml", ".github/workflows/release.yml"] {
        let text = std::fs::read_to_string(workflow).unwrap();
        // The step that greps the release binary, up to the next step.
        let step = text
            .split("- name: ")
            .find(|step| step.starts_with("Release binary takes no test"))
            .unwrap_or_else(|| panic!("{workflow} has no release binary check"));
        assert!(step.contains("grep"), "{step}");
        for name in &names {
            assert!(
                step.contains(name.as_str()),
                "{workflow} does not check the release binary for {name}"
            );
        }
    }
}
