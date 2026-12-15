//! Keeps the documentation in step with the code.
//!
//! - Every name `type =` accepts belongs to exactly one entry of
//!   `docs/databases.json`, every `opened_with` name to another entry, and
//!   every entry has its page in `docs/databases/`.
//! - `docs/databases/README.md` is the support grid rendered from that file;
//!   `GRIDPNT_BLESS_DOCS=1 cargo test --test docs` rewrites it.
//! - Every flag `gridpnt config add` accepts, and every command and flag in
//!   `gridpnt --help` and `gridpnt config --help`, is in `man/gridpnt.1` and
//!   `docs/cli.md`, and those name no flag gridpnt does not accept.
//! - Every relative link and heading anchor in `README.md` and `docs/`
//!   resolves.
//! - Pages in `docs/` keep to what the website's build accepts: tables without
//!   alignment markers, no HTML, and images only from inside `docs/`.
//!
//! The database pages and `docs/databases.json` are written separately from
//! the rest of the documentation, so the tests that read them say so when
//! they are missing.

#[path = "common/dir.rs"]
mod dir;
#[path = "common/markdown.rs"]
mod markdown;

#[path = "common/isolated.rs"]
mod isolated;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use dir::Dir;
use gridpnt::config::{self, parse_ini};
use gridpnt::config_cli::add_flags;
use markdown::{anchors, html_tags, is_external, is_table_separator, links_in, prose_blocks, prose_lines, resolve};

/// Said by every test that waits on the database pages.
const WAITING: &str = "The database pages (docs/databases/*.md) and docs/databases.json are \
                       written separately from the rest of the docs; this test passes once they are in.";

/// The repository's root folder.
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A file's text with Windows line endings read as Unix ones, since a
/// Windows checkout may have converted them.
fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.replace("\r\n", "\n"))
}

/// A path as the messages show it: relative to the repository, with `/`.
fn shown(path: &Path) -> String {
    let relative = path.strip_prefix(repo()).unwrap_or(path);
    let parts: Vec<String> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

// ---------------------------------------------------------------------------
// (a) Every `type =` name has one database page
// ---------------------------------------------------------------------------

/// `docs/databases.json`: one entry for each page in `docs/databases/`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grid {
    databases: Vec<Database>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Database {
    /// The page's file name, without `.md`.
    id: String,
    name: String,
    category: String,
    /// Every `type =` name that opens it.
    types: Vec<String>,
    /// For a product with no type of its own: the types of other entries it
    /// opens through, such as FalkorDB through `redis`.
    #[serde(default)]
    opened_with: Vec<String>,
    language: String,
    /// The SQL dialect family, for SQL databases.
    dialect: Option<String>,
    /// How gridpnt can sign in, most common first, in the words of `SIGN_IN`.
    sign_in: Vec<String>,
    /// `yes`, `role` or `no`: see `SERVER_READ_ONLY` and `GRID_INTRO`.
    server_read_only: String,
    write_mode: bool,
    #[serde(default)]
    see_also: Vec<String>,
}

/// The grid's categories, in the order the page shows them, with headings.
const CATEGORIES: &[(&str, &str)] = &[
    ("relational", "Relational databases"),
    ("warehouse", "Warehouses and query engines"),
    ("lakehouse", "Lakehouses"),
    ("embedded", "Embedded databases and files"),
    ("document", "Document stores"),
    ("key-value", "Key-value stores"),
    ("wide-column", "Wide-column stores"),
    ("graph", "Graph databases"),
    ("search", "Search engines"),
    ("time-series", "Time series"),
    ("logs", "Logs"),
    ("vector", "Vector databases"),
    ("saas", "Spreadsheets and services"),
];

/// The words `sign_in` may use, so that the grid reads the same throughout.
const SIGN_IN: &[&str] = &[
    "none",
    "password",
    "token",
    "API key",
    "certificate",
    "key pair",
    "Kerberos",
    "Windows login",
    "AWS IAM",
    "Google Cloud",
    "Entra ID",
    "OAuth",
    "SAS",
    "CLI login",
    "service account",
];

/// The values of `server_read_only`, and how the grid shows them. The
/// legend in `GRID_INTRO` says what each means.
const SERVER_READ_ONLY: &[(&str, &str)] = &[("yes", "Yes"), ("role", "Read-only role"), ("no", "No")];

/// Read `docs/databases.json` and check that its entries are well formed.
fn read_grid() -> Vec<Database> {
    let path = repo().join("docs/databases.json");
    let Some(text) = read_text(&path) else {
        panic!("docs/databases.json is missing.\n{WAITING}");
    };
    let grid: Grid = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("docs/databases.json is not in the expected shape: {error}"));

    let mut problems = Vec::new();
    let ids: BTreeSet<&str> = grid.databases.iter().map(|d| d.id.as_str()).collect();
    if ids.len() != grid.databases.len() {
        problems.push("two entries share an id".to_string());
    }
    for d in &grid.databases {
        let id = &d.id;
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            problems.push(format!("`{id}`: an id is lower-case letters, digits and hyphens"));
        }
        if !CATEGORIES.iter().any(|(category, _)| *category == d.category) {
            problems.push(format!("{id}: unknown category `{}`", d.category));
        }
        if d.types.is_empty() && d.opened_with.is_empty() {
            problems.push(format!(
                "{id}: needs `types`, or `opened_with` when it has no type of its own"
            ));
        }
        for way in &d.sign_in {
            if !SIGN_IN.contains(&way.as_str()) {
                problems.push(format!("{id}: sign-in `{way}` is not one of {SIGN_IN:?}"));
            }
        }
        if !SERVER_READ_ONLY.iter().any(|(value, _)| *value == d.server_read_only) {
            problems.push(format!(
                "{id}: server_read_only `{}` is not yes, role or no",
                d.server_read_only
            ));
        }
        for other in &d.see_also {
            if !ids.contains(other.as_str()) {
                problems.push(format!("{id}: see_also names `{other}`, which has no entry"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "docs/databases.json:\n  {}\n",
        problems.join("\n  ")
    );
    grid.databases
}

/// `type_names` is the parser's own gate, so each name on it must reach a
/// parser rather than fall through as unknown.
#[test]
fn every_listed_type_name_reaches_the_parser() {
    let unknown: Vec<&str> = config::type_names()
        .iter()
        .copied()
        .filter(|name| {
            let parsed = config::connections(&parse_ini(&format!("[probe]\ntype = {name}")));
            parsed.is_err_and(|error| error.contains("has unknown type"))
        })
        .collect();
    assert!(
        unknown.is_empty(),
        "config::type_names() lists names the parser has no arm for: {unknown:?}"
    );
}

#[test]
fn every_type_name_belongs_to_one_database_page() {
    let grid = read_grid();
    let accepted: BTreeSet<&str> = config::type_names().iter().copied().collect();
    let mut owners: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for d in &grid {
        for name in &d.types {
            owners.entry(name.as_str()).or_default().push(d.id.as_str());
        }
    }

    let mut problems = Vec::new();
    for name in &accepted {
        match owners.get(name).map(Vec::as_slice) {
            None => problems.push(format!("`type = {name}` belongs to no entry")),
            Some([_]) => {}
            Some(ids) => problems.push(format!("`type = {name}` belongs to {}", ids.join(" and "))),
        }
    }
    for (name, ids) in &owners {
        if !accepted.contains(name) {
            problems.push(format!(
                "{} lists `{name}`, which `type =` does not accept",
                ids.join(" and ")
            ));
        }
    }
    for d in &grid {
        for name in &d.opened_with {
            let owned_elsewhere = owners
                .get(name.as_str())
                .is_some_and(|ids| ids.iter().any(|id| *id != d.id));
            if !accepted.contains(name.as_str()) {
                problems.push(format!(
                    "{}: `opened_with` names `{name}`, which `type =` does not accept",
                    d.id
                ));
            } else if !owned_elsewhere {
                problems.push(format!(
                    "{}: `opened_with` names `{name}`, which no other entry has in its `types`",
                    d.id
                ));
            }
        }
    }
    for d in &grid {
        if !repo().join("docs/databases").join(format!("{}.md", d.id)).is_file() {
            problems.push(format!("{} has no page docs/databases/{}.md", d.id, d.id));
        }
    }
    assert!(
        problems.is_empty(),
        "docs/databases.json does not match the code (config::type_names()) and the pages:\n  {}\n\n{WAITING}\n",
        problems.join("\n  ")
    );
}

// ---------------------------------------------------------------------------
// (b) The support grid is rendered from docs/databases.json
// ---------------------------------------------------------------------------

/// The top of `docs/databases/README.md`, above the tables.
const GRID_INTRO: &str = "\
# Databases

Every database gridpnt can open, grouped by kind. Each name links to its
page: how to connect, every way to sign in, the settings, and what you can
query.

- **Query language**: what you type at the `:` prompt, with the SQL dialect
  when it is not the database's own.
- **Sign-in**: the ways gridpnt can sign in, most common first. gridpnt
  never stores the secret; see [Credentials](../connections.md#credentials).
- **Read-only on the server**: *Yes* means the server itself refuses
  writes on the path gridpnt uses: either gridpnt turns on the database's
  read-only mode (a read-only transaction, session or file open), or it
  calls only endpoints that cannot write. *Read-only role* means it is safe
  once you give gridpnt a user, role or key that can only read; gridpnt's
  own check still applies. *No* means gridpnt's
  [read-only check](../safety.md#the-read-only-check) is the only barrier.
- **Write mode**: whether [`write = on`](../connections.md#write-mode) can
  turn on confirmed writes for the connection.

This page is generated from [databases.json](../databases.json) by
`GRIDPNT_BLESS_DOCS=1 cargo test --test docs`. Edit that file, not this
one.
";

/// The support grid: a table for each category, rows in name order.
fn render_grid(databases: &[Database]) -> String {
    let mut page = String::from(GRID_INTRO);
    for (category, heading) in CATEGORIES {
        let mut rows: Vec<&Database> = databases.iter().filter(|d| d.category == *category).collect();
        if rows.is_empty() {
            continue;
        }
        rows.sort_by_key(|d| d.name.to_lowercase());
        page.push_str(&format!("\n## {heading}\n\n"));
        page.push_str("| Database | Query language | Sign-in | Read-only on the server | Write mode |\n");
        page.push_str("|---|---|---|---|---|\n");
        for d in rows {
            let language = match &d.dialect {
                Some(dialect) if *dialect != d.name => format!("{} ({dialect})", d.language),
                _ => d.language.clone(),
            };
            let read_only = SERVER_READ_ONLY
                .iter()
                .find(|(value, _)| *value == d.server_read_only)
                .map_or("?", |(_, shown)| shown);
            let write = if d.write_mode { "Yes" } else { "No" };
            page.push_str(&format!(
                "| [{}]({}.md) | {} | {} | {read_only} | {write} |\n",
                cell(&d.name),
                d.id,
                cell(&language),
                cell(&d.sign_in.join(", ")),
            ));
        }
    }
    page
}

/// Text for a table cell: a `|` would end the cell, so it is escaped.
fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}

#[test]
fn database_grid_matches_databases_json() {
    let rendered = render_grid(&read_grid());
    let path = repo().join("docs/databases/README.md");
    if std::env::var("GRIDPNT_BLESS_DOCS").as_deref() == Ok("1") {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &rendered).unwrap();
        return;
    }
    let current = read_text(&path).unwrap_or_default();
    if current == rendered {
        return;
    }
    let first_difference = current
        .lines()
        .zip(rendered.lines())
        .position(|(have, want)| have != want)
        .unwrap_or_else(|| current.lines().count().min(rendered.lines().count()));
    panic!(
        "docs/databases/README.md is not the grid rendered from docs/databases.json \
         (first difference at line {}).\nRun `GRIDPNT_BLESS_DOCS=1 cargo test --test docs` to rewrite it.\n",
        first_difference + 1
    );
}

// ---------------------------------------------------------------------------
// (c) The man page and docs/cli.md cover every command and flag
// ---------------------------------------------------------------------------

/// What `gridpnt ARGS` prints, run with an empty configuration so that your
/// own connections stay out of it.
fn gridpnt_output(args: &[&str]) -> String {
    let dir = Dir::new(&format!("help{}", args.join("")));
    let isolated = isolated::Isolated::new("docs");
    let output = isolated
        .gridpnt()
        .args(args)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .output()
        .expect("gridpnt runs");
    assert!(
        output.status.success(),
        "gridpnt {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("the help is UTF-8")
}

/// The man page as plain text: macro names, font changes and escapes
/// removed, so that `\fB\-\-host\fR` reads `--host`.
fn man_text() -> String {
    let source = read_text(&repo().join("man/gridpnt.1")).expect("man/gridpnt.1 exists");
    let mut text = String::new();
    for line in source.lines() {
        if line.starts_with(".\\\"") {
            continue;
        }
        let line = match line.strip_prefix('.') {
            Some(request) => request.split_once(' ').map_or("", |(_, arguments)| arguments),
            None => line,
        };
        text.push_str(&line.replace('"', " "));
        text.push('\n');
    }
    for (escape, plain) in [
        ("\\-", "-"),
        ("\\(rs", "\\"),
        ("\\(ti", "~"),
        ("\\(aq", "'"),
        ("\\(dq", "\""),
        ("\\&", ""),
        ("\\fB", ""),
        ("\\fI", ""),
        ("\\fR", ""),
        ("\\fP", ""),
    ] {
        text = text.replace(escape, plain);
    }
    text
}

fn cli_text() -> String {
    read_text(&repo().join("docs/cli.md")).expect("docs/cli.md exists")
}

/// The long flags `text` names (`--host`), without their dashes, and with
/// `_` read as `-`, as gridpnt reads them.
fn long_flags(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .filter_map(|word| word.strip_prefix("--"))
        .filter(|name| name.starts_with(|c: char| c.is_ascii_lowercase()))
        .map(|name| name.replace('_', "-"))
        .collect()
}

/// The commands a help text shows, such as `gridpnt mcp` and
/// `gridpnt config add`: `gridpnt` and the lower-case words after it, up to
/// the gap before the description.
fn help_commands(help: &str) -> BTreeSet<String> {
    help.lines()
        .filter_map(|line| {
            let usage = line.trim_start().split("  ").next()?;
            let mut words = usage.split(' ');
            if words.next()? != "gridpnt" {
                return None;
            }
            let command: Vec<&str> = words
                .take_while(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase()))
                .collect();
            (!command.is_empty()).then(|| format!("gridpnt {}", command.join(" ")))
        })
        .collect()
}

/// Whether `text` holds `phrase` as whole words, however it is wrapped.
fn has_phrase(text: &str, phrase: &str) -> bool {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    text.match_indices(phrase).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(word) && !text[at + phrase.len()..].chars().next().is_some_and(word)
    })
}

#[test]
fn every_config_add_flag_is_in_the_help_the_man_page_and_cli_md() {
    let expected: BTreeSet<&str> = add_flags().iter().map(|(name, _)| *name).collect();
    let mut problems = Vec::new();
    for (name, text) in [
        ("gridpnt config --help", gridpnt_output(&["config", "--help"])),
        ("man/gridpnt.1", man_text()),
        ("docs/cli.md", cli_text()),
    ] {
        let found = long_flags(&text);
        let missing: Vec<String> = expected
            .iter()
            .filter(|flag| !found.contains(**flag))
            .map(|flag| format!("--{flag}"))
            .collect();
        if !missing.is_empty() {
            problems.push(format!("{name} does not mention {}", missing.join(", ")));
        }
    }
    assert!(
        problems.is_empty(),
        "every flag in config_cli::add_flags() must be documented:\n  {}\n",
        problems.join("\n  ")
    );
}

#[test]
fn help_commands_and_flags_are_in_the_man_page_and_cli_md() {
    let helps = [gridpnt_output(&["--help"]), gridpnt_output(&["config", "--help"])];
    let commands: BTreeSet<String> = helps.iter().flat_map(|help| help_commands(help)).collect();
    let flags: BTreeSet<String> = helps.iter().flat_map(|help| long_flags(help)).collect();
    // Guard against a change to the help's layout that would hide everything.
    assert!(commands.contains("gridpnt config set") && commands.contains("gridpnt send"));
    assert!(flags.contains("to") && flags.contains("force"));

    let mut problems = Vec::new();
    for (name, text) in [("man/gridpnt.1", man_text()), ("docs/cli.md", cli_text())] {
        let found = long_flags(&text);
        for command in &commands {
            if !has_phrase(&text, command) {
                problems.push(format!("{name} does not mention `{command}`"));
            }
        }
        for flag in &flags {
            if !found.contains(flag) {
                problems.push(format!("{name} does not mention `--{flag}`"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "the man page and docs/cli.md must cover `gridpnt --help` and `gridpnt config --help`:\n  {}\n",
        problems.join("\n  ")
    );
}

#[test]
fn documented_flags_are_ones_gridpnt_accepts() {
    // `gridpnt` itself reads `--help`, `--version`, `send --to` and
    // `erd --schema` and `install --run` (main.rs), `config set` reads
    // `--force` before its table, and `config remove` reads `--yes`.
    // `--budget` is read by main.rs for `mcp` and every operation.
    let mut accepted: BTreeSet<String> = ["help", "version", "to", "schema", "run", "force", "yes", "budget"]
        .map(String::from)
        .into();
    accepted.extend(add_flags().iter().map(|(name, _)| name.to_string()));
    // `gridpnt mcp` grants each power by a flag of its own.
    accepted.extend(config::POWER_NAMES.iter().map(|power| format!("allow-{power}")));
    // ...and denies each power on by default by another (IFACE-040), and
    // `install` takes `--scope` (IFACE-039).
    accepted.extend(["deny-queries", "deny-spend", "scope"].map(String::from));
    // `install` takes the launch flags, `--print` and `--replace` (IFACE-041).
    accepted.extend(["print", "replace"].map(String::from));
    // Every operation takes its parameters as flags, and `--json`.
    accepted.extend(
        gridpnt::operations::OPERATIONS
            .iter()
            .flat_map(|op| op.params)
            .map(|p| p.name.to_string()),
    );
    accepted.insert("json".into());
    let mut problems = Vec::new();
    for (name, text) in [
        ("gridpnt --help", gridpnt_output(&["--help"])),
        ("gridpnt config --help", gridpnt_output(&["config", "--help"])),
        ("man/gridpnt.1", man_text()),
        ("docs/cli.md", cli_text()),
    ] {
        for flag in long_flags(&text).difference(&accepted) {
            problems.push(format!("{name} mentions `--{flag}`, which gridpnt does not accept"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn config_help_lists_every_type_name() {
    let help = gridpnt_output(&["config", "--help"]);
    let words: BTreeSet<&str> = help.split_whitespace().collect();
    let missing: Vec<&str> = config::type_names()
        .iter()
        .copied()
        .filter(|name| !words.contains(name))
        .collect();
    assert!(missing.is_empty(), "`gridpnt config --help` does not list {missing:?}");
}

// ---------------------------------------------------------------------------
// The Markdown files the checks read
// ---------------------------------------------------------------------------

/// `README.md` and every Markdown file under `docs/`.
fn markdown_files() -> Vec<PathBuf> {
    let mut files = vec![repo().join("README.md")];
    files.extend(docs_pages());
    files
}

/// Every Markdown file under `docs/`, in a stable order.
fn docs_pages() -> Vec<PathBuf> {
    fn walk(dir: &Path, into: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                walk(&path, into);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                into.push(path);
            }
        }
    }
    let mut pages = Vec::new();
    walk(&repo().join("docs"), &mut pages);
    pages.sort();
    pages
}

// ---------------------------------------------------------------------------
// (d) Links and anchors resolve
// ---------------------------------------------------------------------------

/// Whether a resolved path is one of the database pages or their data.
fn in_database_pages(path: &Path) -> bool {
    path.starts_with(repo().join("docs/databases")) || path == repo().join("docs/databases.json")
}

/// Every relative link that does not resolve, each marked with whether it
/// points into the database pages.
fn broken_links() -> Vec<(bool, String)> {
    let mut problems = Vec::new();
    for file in markdown_files() {
        let Some(text) = read_text(&file) else { continue };
        for link in links_in(&text) {
            if is_external(&link.target) {
                continue;
            }
            let at = format!("{}:{}", shown(&file), link.line);
            let (path, anchor) = match resolve(&repo(), &file, &link.target) {
                Ok(resolved) => resolved,
                Err(problem) => {
                    problems.push((false, format!("{at}: {problem}")));
                    continue;
                }
            };
            let into_database_pages = in_database_pages(&path);
            if !path.exists() {
                problems.push((into_database_pages, format!("{at}: `{}` does not exist", link.target)));
                continue;
            }
            let Some(anchor) = anchor else { continue };
            let is_page = path.extension().is_some_and(|ext| ext == "md");
            let headings = if is_page {
                read_text(&path).map(|t| anchors(&t))
            } else {
                None
            };
            if !headings.is_some_and(|headings| headings.contains(&anchor)) {
                let problem = format!("{at}: `{}` has no heading `#{anchor}`", shown(&path));
                problems.push((into_database_pages, problem));
            }
        }
    }
    problems
}

#[test]
fn relative_links_and_anchors_resolve() {
    let problems: Vec<String> = broken_links()
        .into_iter()
        .filter(|(into_database_pages, _)| !into_database_pages)
        .map(|(_, problem)| problem)
        .collect();
    assert!(problems.is_empty(), "broken links:\n  {}\n", problems.join("\n  "));
}

#[test]
fn links_into_the_database_pages_resolve() {
    let problems: Vec<String> = broken_links()
        .into_iter()
        .filter(|(into_database_pages, _)| *into_database_pages)
        .map(|(_, problem)| problem)
        .collect();
    assert!(
        problems.is_empty(),
        "broken links into docs/databases/:\n  {}\n\n{WAITING}\n",
        problems.join("\n  ")
    );
}

// ---------------------------------------------------------------------------
// What the website's build accepts
// ---------------------------------------------------------------------------

#[test]
fn docs_tables_have_no_alignment_markers() {
    let mut problems = Vec::new();
    for page in docs_pages() {
        let Some(text) = read_text(&page) else { continue };
        for (number, line) in prose_lines(&text) {
            if is_table_separator(line) && line.contains(':') {
                problems.push(format!("{}:{number}: `{}`", shown(&page), line.trim()));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "the website rejects table alignment markers; use plain `|---|` separators:\n  {}\n",
        problems.join("\n  ")
    );
}

#[test]
fn docs_images_come_from_inside_docs() {
    let docs = repo().join("docs");
    let mut problems = Vec::new();
    for page in docs_pages() {
        let Some(text) = read_text(&page) else { continue };
        for image in links_in(&text).into_iter().filter(|link| link.image) {
            let at = format!("{}:{}", shown(&page), image.line);
            let inside = !is_external(&image.target)
                && resolve(&repo(), &page, &image.target).is_ok_and(|(path, _)| path.starts_with(&docs));
            if !inside {
                problems.push(format!("{at}: `{}` is not a file inside docs/", image.target));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "images on docs pages must come from inside docs/:\n  {}\n",
        problems.join("\n  ")
    );
}

#[test]
fn docs_pages_have_no_html() {
    let mut problems = Vec::new();
    for page in docs_pages() {
        let Some(text) = read_text(&page) else { continue };
        for (first_line, block) in prose_blocks(&text) {
            for (offset, tag) in html_tags(&block) {
                problems.push(format!("{}:{}: {tag}", shown(&page), first_line + offset));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "docs pages may not hold HTML (a placeholder such as <name> belongs in `code`):\n  {}\n",
        problems.join("\n  ")
    );
}

/// Every operation is documented on both faces: its MCP tool in
/// docs/agents.md beside its command, and its command in docs/cli.md and
/// the man page (IFACE-001). The help itself is checked against them above.
#[test]
fn every_operation_is_documented_on_both_faces() {
    let agents = read_text(&repo().join("docs/agents.md")).expect("docs/agents.md exists");
    let (cli, man) = (cli_text(), man_text());
    let mut problems = Vec::new();
    for op in gridpnt::operations::OPERATIONS {
        let command = format!("gridpnt {}", op.command());
        if op.command_only.is_some() {
            // The person's alone: on the command line, never an MCP tool.
            for (name, text) in [("docs/cli.md", &cli), ("man/gridpnt.1", &man)] {
                if !has_phrase(text, &command) {
                    problems.push(format!("{name} lacks `{command}`"));
                }
            }
            if agents.contains(op.tool) {
                problems.push(format!("docs/agents.md offers `{}`, which is not an MCP tool", op.tool));
            }
            continue;
        }
        if !agents.contains(&format!("| `{}` | `{}` |", op.tool, op.command())) {
            problems.push(format!(
                "docs/agents.md's table lacks `{}` as `{}`",
                op.tool,
                op.command()
            ));
        }
        for (name, text) in [("docs/cli.md", &cli), ("man/gridpnt.1", &man)] {
            if !has_phrase(text, &command) || !text.contains(op.tool) {
                problems.push(format!("{name} lacks `{command}` with its tool `{}`", op.tool));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// gridpnt has no settings operations, since a database carries no gridpnt
/// settings of its own, and the agents' page says so (IFACE-035).
#[test]
fn there_are_no_settings_operations_and_the_docs_say_so() {
    for op in gridpnt::operations::OPERATIONS {
        assert!(
            !op.noun.contains("setting") && !op.tool.contains("setting"),
            "{}",
            op.tool
        );
    }
    let agents = std::fs::read_to_string("docs/agents.md").unwrap();
    assert!(agents.contains("There are no tools for settings"));
}

/// Every parameter in the operation table reaches each face under one
/// name: the MCP tool's schema, `gridpnt NOUN VERB --help`, docs/cli.md and
/// the man page (IFACE-001).
#[test]
fn every_parameter_has_one_name_on_every_face() {
    let (cli, man) = (cli_text(), man_text());
    let mut problems = Vec::new();
    for op in gridpnt::operations::OPERATIONS {
        let command = op.command();
        let mut words: Vec<&str> = command.split(' ').collect();
        words.push("--help");
        let help = gridpnt_output(&words);
        let usage = op.usage();
        // `--json` is global, so the docs say it once rather than per
        // command; the man page writes its arguments in lower case.
        let bare = usage.trim_end_matches(" [--json]");
        let faces = [
            ("--help", help.contains(&usage)),
            ("docs/cli.md", cli.contains(&format!("`{bare}`"))),
            ("man/gridpnt.1", man.to_lowercase().contains(&bare.to_lowercase())),
        ];
        for (name, shown) in faces {
            if !shown {
                problems.push(format!("{name} lacks the usage `{usage}`"));
            }
        }
        let schema = op.input_schema();
        for param in op.params {
            if schema["properties"].get(param.name).is_none() {
                problems.push(format!("{} has no `{}` in its schema", op.tool, param.name));
            }
            if !param.positional && !help.contains(&format!("--{}", param.flag_name())) {
                problems.push(format!(
                    "`gridpnt {} --help` lacks --{}",
                    op.command(),
                    param.flag_name()
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The README and the security policy both say plainly that credentials
/// which can reach no more than intended are what actually protects the
/// data, and that gridpnt's own checks are a second line behind them.
/// Line breaks and emphasis are ignored. (SAFE-011)
#[test]
fn the_docs_say_least_privilege_is_the_real_guarantee() {
    for file in ["README.md", "SECURITY.md"] {
        let text = fs::read_to_string(file).unwrap().replace("**", "").to_lowercase();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for statement in ["least-privilege credentials are the real guarantee", "defence in depth"] {
            assert!(text.contains(statement), "{file} no longer says \"{statement}\"");
        }
    }
}

/// Every default and limit in the operation table reads the same on every
/// face: the MCP tool's schema, `gridpnt NOUN VERB --help`, the tools
/// table in docs/agents.md, and the sentences on `--limit` in docs/cli.md
/// and the man page (IFACE-001).
#[test]
fn every_default_and_limit_is_the_same_on_every_face() {
    use gridpnt::operations::Shape;
    let agents = read_text(&repo().join("docs/agents.md")).expect("docs/agents.md exists");
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (cli, man) = (flat(&cli_text()), flat(&man_text()));
    let mut problems = Vec::new();
    for op in gridpnt::operations::OPERATIONS {
        let schema = op.input_schema();
        let command = op.command();
        let mut words: Vec<&str> = command.split(' ').collect();
        words.push("--help");
        // A sentence may start with the limit, so case is not compared.
        let help = gridpnt_output(&words).to_lowercase();
        let row = agents
            .lines()
            .find(|line| line.starts_with(&format!("| `{}` |", op.tool)))
            .unwrap_or_default()
            .to_lowercase();
        for param in op.params {
            let property = &schema["properties"][param.name];
            let (said, limit) = match param.shape {
                Shape::Count { min, max, default } => {
                    if property["minimum"] != min || property["maximum"] != max {
                        problems.push(format!("{}'s schema gives {} other limits", op.tool, param.name));
                    }
                    // The command line's sentence names the commands each
                    // default and limit is for.
                    let sentence = format!("{default} unless set and at most {max} for");
                    for (face, text) in [("docs/cli.md", &cli), ("man/gridpnt.1", &man)] {
                        let named = text.match_indices(&sentence).any(|(at, _)| {
                            let rest = &text[at + sentence.len()..];
                            let end = rest.find([';', '.']).unwrap_or(rest.len());
                            rest[..end]
                                .split(", ")
                                .next()
                                .unwrap_or_default()
                                .contains(&op.command())
                        });
                        if !named {
                            problems.push(format!(
                                "{face} does not say `--{}` of `{}` is {sentence} it",
                                param.name,
                                op.command()
                            ));
                        }
                    }
                    (format!("{default} unless set, at most {max}"), max)
                }
                Shape::Names { max: Some(max), .. } => {
                    if property["maxItems"] != max {
                        problems.push(format!("{}'s schema gives {} another limit", op.tool, param.name));
                    }
                    (format!("at most {max}"), max)
                }
                _ => continue,
            };
            let described = property["description"].as_str().unwrap_or_default().to_lowercase();
            if !described.contains(&said) {
                problems.push(format!("{}'s schema does not say `{}` is {said}", op.tool, param.name));
            }
            if !help.contains(&said) {
                problems.push(format!(
                    "gridpnt {} --help does not say `{}` is {said}",
                    op.command(),
                    param.name
                ));
            }
            let documented = row.contains(&format!("`{}` ({said})", param.name))
                || row.contains(&format!("`{}` (up to {limit}", param.name));
            if !documented {
                problems.push(format!(
                    "docs/agents.md does not say `{}` of `{}` is {said}",
                    param.name, op.tool
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The docs say plainly that an agent with a shell can read the person's
/// data through the command line (IFACE-004).
#[test]
fn the_docs_say_an_agent_with_a_shell_reads_data_through_the_command_line() {
    let agents = read_text(&repo().join("docs/agents.md")).expect("docs/agents.md exists");
    let cli = cli_text();
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat(&agents).contains("an agent that can run `gridpnt` in a shell can read your data through it"),
        "docs/agents.md"
    );
    assert!(
        flat(&cli).contains("an agent should be given `gridpnt mcp`, not a shell"),
        "docs/cli.md"
    );
    assert!(
        flat(&man_text()).contains("give an agent gridpnt mcp , not a shell"),
        "man/gridpnt.1"
    );
}

/// `run` means executing in every datapnt tool (IFACE-008), so no page
/// presents it as a name for handing a statement over: not the man page,
/// the docs, the nvim help, nor the README.
#[test]
fn no_page_offers_run_as_a_name_for_send() {
    let mut files: Vec<PathBuf> = vec![
        "README.md".into(),
        "man/gridpnt.1".into(),
        "editors/nvim/doc/gridpnt.txt".into(),
    ];
    let mut pending = vec![PathBuf::from("docs")];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "md") {
                files.push(path);
            }
        }
    }
    for file in files {
        let text = fs::read_to_string(&file).unwrap().replace("\r\n", "\n");
        // The man page breaks `.B gridpnt run` onto its own line.
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for old in ["GridpntRun", "gridpnt.run", "require(\"gridpnt\").run"] {
            assert!(!flat.contains(old), "{} names {old}", file.display());
        }
        for said in [
            "gridpnt run is its old name",
            "`run` is the old name of `send`",
            "old name for send",
        ] {
            assert!(
                !flat.contains(said),
                "{} still calls `run` an old name: {said}",
                file.display()
            );
        }
    }
}

/// The values `status` gives for `billed` are a closed list
/// (`BilledStatus::ALL`), and docs/cli.md, docs/agents.md and the `status`
/// tool's description each list exactly that set, in one sentence that
/// starts "`billed` is always one of" and names each value in backticks.
/// (SAFE-008, IFACE-024)
#[test]
fn the_billed_values_are_listed_exactly_in_the_docs_and_the_status_tool() {
    use gridpnt::backend::billing::BilledStatus;
    const LEAD: &str = "`billed` is always one of";
    let listed: BTreeSet<String> = BilledStatus::ALL.iter().map(|s| s.as_str().to_string()).collect();
    // The backticked values of the sentence that starts with LEAD, its
    // lines joined, or None without one.
    let values_in = |text: &str| -> Option<BTreeSet<String>> {
        let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let start = joined.find(LEAD)? + LEAD.len();
        let sentence = &joined[start..];
        let sentence = &sentence[..sentence
            .find(". ")
            .or_else(|| sentence.find('.'))
            .unwrap_or(sentence.len())];
        Some(sentence.split('`').skip(1).step_by(2).map(str::to_string).collect())
    };
    let status = gridpnt::operations::OPERATIONS
        .iter()
        .find(|op| op.tool == "status")
        .expect("a status operation");
    let mut problems = Vec::new();
    for (name, text) in [
        ("docs/cli.md".to_string(), cli_text()),
        (
            "docs/agents.md".to_string(),
            read_text(&repo().join("docs/agents.md")).expect("docs/agents.md exists"),
        ),
        (
            "the status tool's description".to_string(),
            status.description.to_string(),
        ),
    ] {
        match values_in(&text) {
            None => problems.push(format!("{name} has no sentence starting {LEAD}")),
            Some(values) if values != listed => {
                problems.push(format!("{name} lists {values:?}, but status gives {listed:?}"))
            }
            Some(_) => {}
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
