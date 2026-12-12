//! The vendor clients interpret input as scripts. Submit one physical SQL line,
//! keep connection commands outside user SQL, and feed secrets through stdin.

use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;

use crate::private_file::TempFile;

use super::rows::BYTE_LIMIT;
use super::{Operation, Result, ResultSet, Sql, Value};
use crate::backend::{csv, process};

pub(in crate::backend) enum Client {
    Sqlcl {
        connect: String,
    },
    Db2 {
        database: String,
    },
    ClpPlus {
        target: String,
    },
    Hdbsql {
        key: Option<String>,
        node: Option<String>,
        database: Option<String>,
    },
}

pub(in crate::backend) struct Cli {
    pub program: PathBuf,
    pub client: Client,
    pub user: Option<String>,
    pub password: Option<String>,
}

const MARKER: &str = "GRIDPNT_RESULT_BEGIN";

/// Remove SQL comments and line breaks without modifying quoted data. A
/// newline in a literal cannot be represented on a single script input line.
pub(in crate::backend) fn statement(sql: &str) -> Result<String> {
    let mut chars = sql.chars().peekable();
    let mut line = String::new();
    let mut quote = None;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c.is_control() && c != '\t' {
                return Err("line break or control character in a quoted CLI value".into());
            }
            line.push(c);
            if c == q {
                if chars.next_if_eq(&q).is_some() {
                    line.push(q);
                } else {
                    quote = None;
                }
            }
        } else if matches!(c, '\'' | '"' | '`') {
            line.push(c);
            quote = Some(c);
        } else if c == '-' && chars.next_if_eq(&'-').is_some() {
            for ch in chars.by_ref() {
                if matches!(ch, '\r' | '\n') {
                    break;
                }
            }
            line.push(' ');
        } else if c == '/' && chars.next_if_eq(&'*').is_some() {
            // Preserve optimizer hints, which some catalog queries may rely on.
            line.push_str("/*");
            while let Some(ch) = chars.next() {
                line.push(if ch.is_whitespace() { ' ' } else { ch });
                if ch == '*' && chars.next_if_eq(&'/').is_some() {
                    line.push('/');
                    break;
                }
            }
        } else if c.is_whitespace() {
            line.push(' ');
        } else {
            line.push(c);
        }
    }
    let line = line.trim().trim_end_matches([';', ' ']).trim_start_matches([';', ' ']);
    // COPY, LOAD, SHOW, and DESCRIBE are also local client commands.
    let mut start = line.trim_start_matches('(').trim_start();
    while let Some(comment) = start.strip_prefix("/*") {
        start = comment
            .split_once("*/")
            .ok_or("unterminated SQL comment")?
            .1
            .trim_start();
    }
    let word = start
        .split(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if !matches!(
        word.as_str(),
        "SELECT"
            | "WITH"
            | "VALUES"
            | "INSERT"
            | "UPDATE"
            | "DELETE"
            | "MERGE"
            | "CREATE"
            | "ALTER"
            | "DROP"
            | "TRUNCATE"
            | "GRANT"
            | "REVOKE"
            | "COMMENT"
            | "RENAME"
    ) {
        return Err("statement is not supported by the SQL script transport".into());
    }
    Ok(line.into())
}

impl Cli {
    fn user(&self) -> Result<&str> {
        self.user
            .as_deref()
            .filter(|s| {
                !s.is_empty() && !s.starts_with('-') && s.chars().all(|c| c.is_alphanumeric() || "_.$#-".contains(c))
            })
            .ok_or_else(|| "CLI authentication needs a valid database user".into())
    }
    fn password(&self) -> Result<&str> {
        self.password
            .as_deref()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .ok_or_else(|| "CLI authentication needs a single-line password in the environment".into())
    }
    fn quoted_password(&self) -> Result<String> {
        let pw = self.password()?;
        if pw.contains('"') {
            return Err("this CLI cannot quote a password containing a double quote".into());
        }
        Ok(format!("\"{pw}\""))
    }
}

impl Sql for Cli {
    fn run(&mut self, sql: &str, cap: usize, read_only: bool, op: &Operation) -> Result<ResultSet> {
        let sql = statement(sql)?;
        let mut cmd = crate::backend::proxy::command(&self.program)
            .map_err(|e| format!("cannot start {}: {e}", self.program.display()))?;
        let mut batch = None;
        let end = if read_only { "ROLLBACK" } else { "COMMIT" };
        let (name, input) = match &self.client {
            Client::Sqlcl { connect } => {
                cmd.args(["-S", "/nolog"]);
                let connect = format!("CONNECT {}/{}@{connect}", self.user()?, self.quoted_password()?);
                let begin = if read_only { "SET TRANSACTION READ ONLY;\n" } else { "" };
                (
                    "Oracle SQLcl (sql)",
                    format!(
                        "SET ECHO OFF\nSET DEFINE OFF\nWHENEVER SQLERROR EXIT FAILURE ROLLBACK\nWHENEVER OSERROR EXIT FAILURE ROLLBACK\n{connect}\nSET SQLFORMAT csv\nSET FEEDBACK OFF\n{begin}PROMPT {MARKER}\n{sql};\nEXIT SUCCESS {end}\n"
                    ),
                )
            }
            Client::Db2 { database } => {
                cmd.args(["-st", "+c", "+p", "+v"]).env_remove("DB2OPTIONS");
                let auth = if self.user.is_some() {
                    format!(" USER {} USING {}", self.user()?, self.quoted_password()?)
                } else {
                    String::new()
                };
                (
                    "IBM Db2 CLP (db2)",
                    format!("CONNECT TO {database}{auth};\nECHO {MARKER};\n{sql};\n{end};\nTERMINATE;\n"),
                )
            }
            Client::ClpPlus { target } => {
                cmd.args(["-nw", "-s", "/nolog"]);
                let user = self.user()?;
                let pw = self.password()?;
                (
                    "IBM CLPPlus (clpplus)",
                    format!(
                        "WHENEVER SQLERROR EXIT FAILURE ROLLBACK\nCONNECT {user}@{target}\n{pw}\nSET AUTOCOMMIT OFF\nSET DEFINE OFF\nSET FEEDBACK OFF\nSET PAGESIZE 50000\nSET LINESIZE 32767\nPROMPT {MARKER}\n{sql};\nEXIT SUCCESS {end}\n"
                    ),
                )
            }
            Client::Hdbsql { key, node, database } => {
                cmd.args([
                    "-quiet",
                    "-j",
                    "-z",
                    "-x",
                    "-F",
                    ",",
                    "-g",
                    "?",
                    "-resultencoding",
                    "UTF8",
                    "-e",
                    "-c",
                    ";",
                ]);
                let input = if let Some(key) = key {
                    cmd.arg("-U").arg(key);
                    String::new()
                } else {
                    cmd.arg("-n")
                        .arg(node.as_deref().ok_or("hdbsql needs host:port")?)
                        .arg("-u")
                        .arg(self.user()?)
                        .arg("-stdin");
                    format!("-p {}\n", self.quoted_password()?)
                };
                if let Some(db) = database {
                    cmd.arg("-d").arg(db);
                }
                let begin = if read_only { "SET TRANSACTION READ ONLY;\n" } else { "" };
                let file = TempFile::create(
                    &std::env::temp_dir(),
                    "gridpnt-hdbsql",
                    "sql",
                    &format!("{begin}{sql};\n{end};\n"),
                )?;
                cmd.arg("-I").arg(file.path());
                batch = Some(file);
                ("SAP HANA hdbsql", input)
            }
        };
        let aligned = matches!(self.client, Client::Db2 { .. } | Client::ClpPlus { .. });
        let marked = !matches!(self.client, Client::Hdbsql { .. });
        let csv_null = if marked { "" } else { "?" };
        let mut stdout_prefix = Vec::new();
        let result = process::run(
            cmd,
            Some(input.as_bytes()),
            || op.remaining(),
            |e| {
                if e.kind() == io::ErrorKind::NotFound {
                    format!("{name} was not found; install it on PATH or configure its executable path")
                } else {
                    format!("cannot start {name}: {e}")
                }
            },
            name,
            |reader| {
                let mut reader = BufReader::new(DiagnosticPrefix {
                    reader,
                    prefix: &mut stdout_prefix,
                });
                if marked {
                    wait_for_marker(&mut reader)?;
                }
                if !read_only {
                    io::copy(&mut reader, &mut io::sink()).map_err(|e| e.to_string())?;
                    return Ok(csv::Output::default());
                }
                if aligned {
                    table(reader, cap)
                } else {
                    csv::read_bounded(reader, csv_null, cap, BYTE_LIMIT)
                }
            },
        );
        drop(batch);
        let output = result.map_err(|error| {
            if error == "cancelled" || error.starts_with("timed out after ") {
                return error;
            }
            let stdout = String::from_utf8_lossy(&stdout_prefix);
            let tag = error
                .lines()
                .chain(stdout.lines())
                .find_map(|line| self.client.error_tag(line.trim()));
            let engine = match self.client {
                Client::Sqlcl { .. } => "Oracle",
                Client::Db2 { .. } | Client::ClpPlus { .. } => "Db2",
                Client::Hdbsql { .. } => "HANA",
            };
            let message = match &self.password {
                Some(pw) if !pw.is_empty() => error.replace(pw, "[redacted]"),
                _ => error,
            };
            format!("[{}] {message}", tag.unwrap_or_else(|| format!("{engine} unknown")))
        })?;
        Ok(ResultSet {
            column_types: vec![String::new(); output.header.len()],
            columns: output.header,
            rows: output
                .rows
                .into_iter()
                .map(|r| {
                    r.into_iter()
                        .map(|v| match v {
                            None => Value::Null,
                            Some(s) => Value::Text(s),
                        })
                        .collect()
                })
                .collect(),
            truncated: output.truncated,
        })
    }
}

// Some clients write diagnostics to stdout even on a failing exit status.
// Capture a bounded prefix; never copy its contents into an error message.
struct DiagnosticPrefix<'a, R> {
    reader: R,
    prefix: &'a mut Vec<u8>,
}
impl<R: Read> Read for DiagnosticPrefix<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(buf)?;
        self.prefix.extend_from_slice(&buf[..n.min(8192 - self.prefix.len())]);
        Ok(n)
    }
}

impl Client {
    fn error_tag(&self, line: &str) -> Option<String> {
        match self {
            Client::Sqlcl { .. } => {
                let (code, _) = line.strip_prefix("ORA-")?.split_once(':')?;
                (code.len() == 5 && code.bytes().all(|c| c.is_ascii_digit())).then(|| format!("Oracle ORA-{code}"))
            }
            Client::Db2 { .. } | Client::ClpPlus { .. } => {
                let (code, _) = line.strip_prefix("SQL")?.split_once('N')?;
                let n = code.parse::<u32>().ok()?;
                Some(format!("Db2 SQL-{n}"))
            }
            Client::Hdbsql { .. } => {
                let (code, _) = line.strip_prefix("* ")?.split_once(':')?;
                Some(format!("HANA {}", code.trim().parse::<i32>().ok()?))
            }
        }
    }
}

fn wait_for_marker(reader: &mut impl BufRead) -> Result<()> {
    let mut prefix = reader.take(65536);
    let mut line = String::new();
    while prefix.read_line(&mut line).map_err(|e| e.to_string())? > 0 {
        if line.trim() == MARKER {
            return Ok(());
        }
        line.clear();
    }
    Err("database CLI did not reach the query (check the connection and client settings)".into())
}

// CLP and CLPPlus underline each header with a dash ruler. Split on those
// boundaries so embedded spaces and empty values do not shift later columns.
fn table(reader: impl BufRead, cap: usize) -> Result<csv::Output> {
    let mut input = reader.take((BYTE_LIMIT + 1) as u64);
    let mut header = String::new();
    let mut result = csv::Output::default();
    let mut offsets = Vec::new();
    let mut line = String::new();
    while input.read_line(&mut line).map_err(|e| e.to_string())? != 0 {
        if input.limit() == 0 {
            result.truncated = true;
            break;
        }
        let text = line.trim_end_matches(['\r', '\n']);
        if offsets.is_empty() {
            if !text.is_empty() && text.bytes().all(|b| b == b'-' || b == b' ') && text.contains('-') {
                for (i, b) in text.bytes().enumerate() {
                    if b == b'-' && (i == 0 || text.as_bytes()[i - 1] == b' ') {
                        offsets.push(i);
                    }
                }
                result.header = fields(&header, &offsets)?;
            } else if !text.trim().is_empty() {
                header = text.to_owned();
            }
        } else if text.trim().is_empty()
            || text.starts_with("DB20000I ")
            || text.trim_end().ends_with(" record(s) selected.")
        {
            // The native client appends a row count and status for COMMIT/TERMINATE.
            if !text.trim().is_empty() {
                break;
            }
        } else if result.rows.len() == cap {
            result.truncated = true;
            break;
        } else {
            result.rows.push(
                fields(text, &offsets)?
                    .into_iter()
                    .map(|s| (s != "-").then_some(s))
                    .collect(),
            );
        }
        line.clear();
    }
    // Drain client status output before waiting for process exit.
    if !result.truncated {
        io::copy(&mut input, &mut io::sink()).map_err(|e| e.to_string())?;
    }
    if result.header.is_empty() && !result.truncated {
        return Err("Db2 CLI did not return a table header".into());
    }
    Ok(result)
}

fn fields(line: &str, starts: &[usize]) -> Result<Vec<String>> {
    starts
        .iter()
        .enumerate()
        .map(|(i, start)| {
            let end = starts.get(i + 1).copied().unwrap_or(line.len()).min(line.len());
            line.get((*start).min(end)..end)
                .map(|s| s.trim().to_owned())
                .ok_or_else(|| "invalid column boundary in Db2 CLI output".into())
        })
        .collect()
}
