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

/// Every `.rs` file under `dir`, with its text.
fn rust_sources(dir: &str) -> Vec<(std::path::PathBuf, String)> {
    let mut files = Vec::new();
    let mut pending = vec![Path::new(dir).to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                // A Windows checkout may have CRLF line endings; the rules
                // below match on "\n", so read every file with LF only.
                let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
                files.push((path, text));
            }
        }
    }
    files.sort();
    files
}

/// gridpnt has no SQL editor of its own and embeds no vim or Neovim
/// (EDIT-001). What it checks, plainly:
///
/// - no package in Cargo.lock is a text-editing widget, a line editor, a
///   text buffer for editors, or a vim/Neovim binding (by name);
/// - no source starts Neovim embedded (`--embed`) or speaks its RPC;
/// - the grid's only place to type is the one-line prompt: `Prompt` holds a
///   single `line: String`, and nothing in the interface inserts a line
///   break into typed text. A long statement goes to the person's own
///   `$EDITOR` (`src/tui/editor.rs`), which runs as a separate program.
#[test]
fn no_sql_editor_and_no_embedded_vim() {
    const EDITORS: [&str; 22] = [
        "tui-textarea",
        "ratatui-textarea",
        "edtui",
        "tui-input",
        "tui-prompts",
        "rustyline",
        "reedline",
        "linefeed",
        "liner",
        "ropey",
        "xi-rope",
        "crop",
        "helix-core",
        "helix-view",
        "nvim-rs",
        "nvim-oxi",
        "neovim-lib",
        "neovim",
        "nvim",
        "vim",
        "vimrs",
        "kibi",
    ];
    let found: Vec<_> = locked_packages()
        .into_iter()
        .filter(|package| {
            EDITORS.contains(&package.as_str())
                || ["vim", "nvim", "neovim"]
                    .iter()
                    .any(|word| package.starts_with(&format!("{word}-")) || package.starts_with(&format!("{word}_")))
        })
        .collect();
    assert!(found.is_empty(), "the build holds an editor or vim binding: {found:?}");

    let mut problems = Vec::new();
    for (path, text) in rust_sources("src") {
        for marker in ["\"--embed\"", "nvim_buf_", "nvim_input", "msgpack"] {
            if text.contains(marker) {
                problems.push(format!("{} names {marker}", path.display()));
            }
        }
        let in_interface = path.components().any(|part| part.as_os_str() == "tui");
        // Typed text lives only in the prompt's one `line`; the ? overlay and
        // the cell inspector build display text, which may break lines.
        let breaks_the_line = text.lines().any(|l| {
            let l = l.trim();
            (l.contains("line.push") || l.contains("line.insert")) && l.contains("\\n")
        });
        if in_interface && breaks_the_line {
            problems.push(format!("{} puts a line break into typed text", path.display()));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));

    let app = std::fs::read_to_string("src/tui/app.rs").unwrap();
    let start = app.find("struct Prompt {").expect("the one-line prompt");
    let prompt = &app[start..start + app[start..].find('}').unwrap()];
    let typed: Vec<&str> = prompt
        .lines()
        .map(str::trim)
        .filter(|line| line.ends_with("String,") || line.contains("Vec<String>"))
        .collect();
    assert_eq!(typed, ["line: String,", "prev_filter: String,"], "{prompt}");
}

/// The modules in `src/backend/` that are not one database's backend but
/// what several share: helpers any backend may use. `enterprise` is the
/// shared base (the `Operation` trait, its HTTP and command-line clients,
/// row building) that the HTTP backends and the db2, hana, oracle and
/// teradata modules are built on.
const SHARED_BACKEND_MODULES: [&str; 17] = [
    "auth_ext",
    "billing",
    "cloud_auth",
    "csv",
    "documents",
    "endpoint",
    "enterprise",
    "gcp",
    "json_stream",
    "logs",
    "mod",
    "process",
    "proxy",
    "refuse_once",
    "spreadsheet",
    "sql_limit",
    "tls",
];

/// Where code outside a backend's own module may name it, and why. Each is
/// a registry or a shared reader, not behaviour of the backend's own.
const NAMES_A_BACKEND: [(&str, &[&str], &str); 11] = [
    (
        "src/main.rs",
        &["*"],
        "open() is the registry: the one place a connection's type becomes its backend",
    ),
    (
        "src/backend/billing.rs",
        &["duckdb"],
        "billing is the registry of which types bill by the statement; MotherDuck is told \
         from DuckDB by the address, with DuckDB's own test of it",
    ),
    (
        "src/guard/mql",
        &["mongodb"],
        "the MQL guard reads a statement with the same BSON reader the MongoDB backend sends \
         it with, so the guard and the wire cannot read it differently",
    ),
    (
        "src/privacy.rs",
        &[
            "cosmos",
            "solr",
            "azuretable",
            "meilisearch",
            "cloudwatchlogs",
            "dynamodb",
        ],
        "privacy mode lets gridpnt's own fixed sentences through unchanged, and knows them by \
         the constants that hold them; its table of each backend's error shapes is allowed \
         too, as the scrubber's knowledge of how each database words an error (DB-010 ruling)",
    ),
    (
        "src/config_cli.rs",
        &["snowflake"],
        "`config add` offers the Snowflake CLI's profile names, read with the backend's own \
         reader of that file",
    ),
    // A backend built on another's public pieces: its own code stays in
    // its own module.
    (
        "src/backend/access.rs",
        &["sqlite", "duckdb"],
        "an Access file is exported into a SQLite file and served by the SQLite backend; \
         DuckDB's test for a statement naming a file is shared",
    ),
    (
        "src/backend/deltasharing/",
        &["duckdb"],
        "a shared table's files are read through the DuckDB backend",
    ),
    (
        "src/backend/duckdb/spatial.rs",
        &["sqlite"],
        "a GeoPackage is a SQLite file; its layers are read with SQLite's read-only open",
    ),
    (
        "src/backend/azuremonitor/",
        &["kusto"],
        "Azure Monitor answers KQL in Azure Data Explorer's reply shape",
    ),
    (
        "src/backend/sparql/",
        &["neptune"],
        "a Neptune SPARQL endpoint is signed by the Neptune backend's own rule",
    ),
    (
        "src/backend/loki/",
        &["prometheus"],
        "Loki's metric queries answer in Prometheus's reply shape",
    ),
];

/// The module path of a source file: `src/backend/x/y.rs` is
/// `[backend, x, y]`, and `mod.rs` names its folder.
fn module_path(file: &Path) -> Vec<String> {
    let mut parts: Vec<String> = file
        .strip_prefix("src")
        .unwrap()
        .components()
        .map(|c| c.as_os_str().to_string_lossy().trim_end_matches(".rs").to_string())
        .collect();
    if parts.last().is_some_and(|last| last == "mod") {
        parts.pop();
    }
    parts
}

/// The modules of `src/backend` a source file names, by `backend::NAME`
/// (also in a `backend::{...}` group) or, inside `src/backend`, by
/// `super::NAME`. Comments and a closing `#[cfg(test)] mod tests` are not
/// read: a test may use any backend.
fn backend_modules_named(file: &Path, text: &str) -> BTreeSet<String> {
    let code = match text.find("#[cfg(test)]\nmod tests") {
        Some(end) => &text[..end],
        None => text,
    };
    let code: String = code
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .map(|line| format!("{line}\n"))
        .collect();
    let module = module_path(file);
    let word = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect()
    };
    let mut named = BTreeSet::new();
    let mut take = |rest: &str| {
        if let Some(group) = rest.strip_prefix('{') {
            let group = &group[..group.find('}').unwrap_or(group.len())];
            for item in group.split(',') {
                named.insert(word(item.trim()));
            }
        } else {
            named.insert(word(rest));
        }
    };
    for (at, _) in code.match_indices("backend::") {
        take(&code[at + "backend::".len()..]);
    }
    // `super::super::NAME` from `[backend, x, y]` is `backend::NAME`.
    if module.first().is_some_and(|m| m == "backend") && module.len() >= 2 {
        let chain = "super::".repeat(module.len() - 1);
        for (at, _) in code.match_indices(&chain) {
            let before = &code[..at];
            if !before.ends_with("super::") {
                take(&code[at + chain.len()..]);
            }
        }
    }
    named.remove("");
    named
}

/// Adding a backend means writing its module and passing the shared
/// conformance suite; nothing outside `src/backend/<name>/` is specific to
/// it (DB-010). This fails when code outside a backend's module names that
/// module or its types, except where `NAMES_A_BACKEND` says why. It reads
/// module paths, so a table keyed by a type's name as text is not caught
/// here: the configuration's `Kind` and the language server's dialects are
/// registries by nature, and privacy mode's table of error shapes is an
/// allowed exception, named with the privacy entry below.
#[test]
fn no_backend_is_named_outside_its_own_module() {
    let mut backends = BTreeSet::new();
    for entry in std::fs::read_dir("src/backend").unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().trim_end_matches(".rs").to_string();
        if !SHARED_BACKEND_MODULES.contains(&name.as_str()) && !name.contains('.') {
            backends.insert(name);
        }
    }
    assert!(
        backends.contains("sqlite") && backends.contains("postgres"),
        "{backends:?}"
    );

    let mut problems = Vec::new();
    let mut excepted_used = BTreeSet::new();
    for (path, text) in rust_sources("src") {
        let module = module_path(&path);
        let own = (module.first().is_some_and(|m| m == "backend"))
            .then(|| module.get(1).cloned())
            .flatten();
        let shown = path.display().to_string().replace('\\', "/");
        for name in backend_modules_named(&path, &text) {
            if !backends.contains(&name) || own.as_deref() == Some(name.as_str()) {
                continue;
            }
            let allowed = NAMES_A_BACKEND.iter().find(|(place, names, _)| {
                shown.starts_with(place) && (names.contains(&"*") || names.contains(&name.as_str()))
            });
            match allowed {
                Some((place, _, _)) => {
                    excepted_used.insert(*place);
                }
                None => problems.push(format!("{shown} names the {name} backend")),
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    // An exception nothing needs any more is taken off the list.
    for (place, _, _) in NAMES_A_BACKEND {
        assert!(
            excepted_used.contains(place),
            "{place} no longer names a backend; drop its exception"
        );
    }
}

/// The mouse is never required: the interface never asks the terminal for
/// mouse events and handles none, so every function has to be on a key
/// (NAV-001).
#[test]
fn the_interface_never_takes_the_mouse() {
    let forbidden = ["EnableMouseCapture", "MouseEvent", "Event::Mouse", "mouse_capture"];
    for (path, text) in rust_sources("src") {
        for word in forbidden {
            assert!(
                !text.contains(word),
                "{} mentions {word}; gridpnt is driven by keys alone",
                path.display()
            );
        }
    }
}

/// Appearance is set in one small file, colors.ini, and nowhere else
/// (LOOK-004): no connection setting is about how gridpnt looks, and the
/// theme is read from that one file name only. The terminal's own NO_COLOR
/// and COLORTERM say what the terminal can show; they are not a second
/// place to choose colours.
#[test]
fn colours_are_set_in_one_file_only() {
    const LOOKS: [&str; 9] = [
        "color",
        "colour",
        "theme",
        "style",
        "font",
        "border",
        "accent",
        "palette",
        "background",
    ];
    let settings: Vec<&str> = gridpnt::config_cli::add_flags().iter().map(|(_, key)| *key).collect();
    let looks: Vec<_> = settings
        .iter()
        .filter(|key| LOOKS.iter().any(|word| key.contains(word)))
        .collect();
    assert!(looks.is_empty(), "connection settings about appearance: {looks:?}");

    // An appearance key in connections.ini changes nothing.
    let ini = gridpnt::config::parse_ini("[shop]\ntype = sqlite\npath = shop.db\ntheme = nord\naccent = #ff0000\n");
    let shop = format!("{:?}", gridpnt::config::connections(&ini).unwrap()[0]);
    assert!(!shop.contains("nord") && !shop.contains("ff0000"), "{shop}");

    // The theme is read from colors.ini alone: no other file name and no
    // variable that names a theme or a colours file appears in the loader.
    let source = std::fs::read_to_string("src/tui/theme.rs").unwrap();
    // The loader itself, not its unit tests' made-up file names.
    let theme = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
    let files: Vec<&str> = theme
        .match_indices(".ini\"")
        .map(|(at, _)| {
            let start = theme[..at].rfind('"').unwrap() + 1;
            &theme[start..at + 4]
        })
        .collect();
    assert!(
        !files.is_empty() && files.iter().all(|f| *f == "colors.ini"),
        "{files:?}"
    );
    for (path, text) in rust_sources("src") {
        for var in ["GRIDPNT_THEME", "GRIDPNT_COLORS", "GRIDPNT_COLOURS"] {
            assert!(!text.contains(var), "{} reads {var}", path.display());
        }
    }
}

/// Every `GRIDPNT_TEST_` variable a test build reads, and the name of the
/// sandbox its folder lookups fall into, appear only under
/// `cfg(debug_assertions)`, and the release check in CI and in the release
/// workflow looks for every one of them in the release binary, so no
/// release takes a test's folder or home in place of the person's own
/// (IFACE-011).
#[test]
fn no_release_binary_reads_a_test_variable() {
    let mut names = BTreeSet::new();
    for (path, text) in rust_sources("src") {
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
        // The sandbox a test build's folder lookups fall into
        // (src/env_folder.rs) is named only under the same guard.
        for (i, line) in lines.iter().enumerate() {
            if !line.contains("\"gridpnt-test-sandbox\"") {
                continue;
            }
            let guarded = lines[..i]
                .iter()
                .rev()
                .take(3)
                .any(|before| before.contains("#[cfg(debug_assertions)]"));
            assert!(
                guarded,
                "{}:{} names the sandbox outside cfg(debug_assertions)",
                path.display(),
                i + 1
            );
            names.insert("gridpnt-test-sandbox".to_string());
        }
    }
    assert!(
        names.contains("GRIDPNT_TEST_OWN_FOLDER")
            && names.contains("GRIDPNT_TEST_OWN_HOME")
            && names.contains("gridpnt-test-sandbox"),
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
