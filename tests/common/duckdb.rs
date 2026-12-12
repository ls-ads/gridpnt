//! Real DuckDB fixtures shared by the backend and conformance suites.
//!
//! These suites check gridpnt against the real DuckDB CLI, the one program
//! a test build lets them start: `allow_real` names exactly that program,
//! as found on PATH, to src/host_program.rs, and nothing beside it.

#![allow(dead_code)]

#[path = "dir.rs"]
mod dir;
#[path = "isolated.rs"]
pub mod isolated;

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

pub use dir::Dir;

// An aggregate must examine the input before it can emit its first row.
pub const SLOW: &str = "SELECT sum(sin(i)) FROM range(1000000000000) AS numbers(i)";

const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Let gridpnt, in this test process, start the real DuckDB CLI and no
/// other program.
pub fn allow_real() {
    if let Some(duckdb) = isolated::find_on_path("duckdb") {
        gridpnt::host_program::allow_for_tests(duckdb);
    }
}

pub fn version() -> Option<(u64, u64, u64)> {
    allow_real();
    let output = Command::new("duckdb")
        .args(["-init", NULL_DEVICE, "-version"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_version(&String::from_utf8_lossy(&output.stdout))
        .or_else(|| parse_version(&String::from_utf8_lossy(&output.stderr)))
}

fn parse_version(output: &str) -> Option<(u64, u64, u64)> {
    fn number(input: &str) -> Option<(u64, &str)> {
        let end = input.find(|c: char| !c.is_ascii_digit()).unwrap_or(input.len());
        Some((input[..end].parse().ok()?, &input[end..]))
    }
    output.split('v').skip(1).find_map(|suffix| {
        let (major, rest) = number(suffix)?;
        let (minor, rest) = number(rest.strip_prefix('.')?)?;
        let (patch, _) = number(rest.strip_prefix('.')?)?;
        Some((major, minor, patch))
    })
}

pub fn workspace(name: &str) -> Option<Dir> {
    match Command::new("duckdb")
        .args(["-init", NULL_DEVICE, "-version"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) => assert!(output.status.success(), "duckdb -version failed: {}", output.status),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let reason = "DuckDB CLI is absent from PATH (install DuckDB 1.2.0+)";
            assert!(
                std::env::var("GRIDPNT_REQUIRE_DUCKDB").as_deref() != Ok("1"),
                "{reason}"
            );
            eprintln!("skipping {name}: {reason}");
            return None;
        }
        Err(e) => panic!("cannot run duckdb -version: {e}"),
    }
    allow_real();
    let dir = Dir::new(name);
    std::fs::create_dir_all(&dir.0).unwrap();
    Some(dir)
}

pub fn setup(path: &Path, sql: &str) {
    let v = version().unwrap_or((2, 0, 1));
    let mut cmd = Command::new("duckdb");
    cmd.arg(path);
    if v >= (1, 5, 1) {
        cmd.arg("-no-init");
    } else {
        cmd.args(["-init", NULL_DEVICE]);
    }
    if v >= (2, 0, 0) {
        cmd.arg("-no-agent");
    }
    let output = cmd.args(["-bail", "-c", sql]).stdin(Stdio::null()).output().unwrap();
    assert!(
        output.status.success(),
        "DuckDB fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Whether the installed DuckDB has `extension` (installed beforehand with
/// `INSTALL`). Tests that need one skip without it, unless
/// GRIDPNT_REQUIRE_DUCKDB_EXTENSIONS=1.
pub fn extension(name: &str) -> bool {
    // Older CLIs (1.2, 1.4) exit 0 after a failed statement unless told to
    // bail, so a missing extension also shows as an error on stderr.
    let loaded = Command::new("duckdb")
        .args(["-init", NULL_DEVICE, "-bail", ":memory:", "-c"])
        .arg(format!("SET autoinstall_known_extensions = false; LOAD {name}"))
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success() && !String::from_utf8_lossy(&output.stderr).contains("Error"));
    if !loaded {
        let reason = format!("DuckDB's {name} extension is not installed");
        assert!(
            std::env::var("GRIDPNT_REQUIRE_DUCKDB_EXTENSIONS").as_deref() != Ok("1"),
            "{reason}"
        );
        eprintln!("skipping: {reason}");
    }
    loaded
}

/// A cell in a test workbook.
pub enum Cell {
    Number(f64),
    Text(&'static str),
    Bool(bool),
    Empty,
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Write an `.xlsx` workbook with these sheets, as a ZIP archive whose
/// members are stored, which every reader accepts.
pub fn workbook(path: &Path, sheets: &[(&str, Vec<Vec<Cell>>)]) {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    };
    let column = |i: usize| char::from(b'A' + i as u8);
    let mut members: Vec<(String, String)> = Vec::new();
    let overrides: String = (1..=sheets.len())
        .map(|i| format!("<Override PartName=\"/xl/worksheets/sheet{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"))
        .collect();
    members.push((
        "[Content_Types].xml".into(),
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>{overrides}</Types>"),
    ));
    members.push((
        "_rels/.rels".into(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>".into(),
    ));
    let listed: String = sheets
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            format!(
                "<sheet name=\"{}\" sheetId=\"{}\" r:id=\"rId{}\"/>",
                escape(name),
                i + 1,
                i + 1
            )
        })
        .collect();
    members.push((
        "xl/workbook.xml".into(),
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>{listed}</sheets></workbook>"),
    ));
    let links: String = (1..=sheets.len())
        .map(|i| format!("<Relationship Id=\"rId{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{i}.xml\"/>"))
        .collect();
    members.push((
        "xl/_rels/workbook.xml.rels".into(),
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{links}</Relationships>"),
    ));
    for (i, (_, rows)) in sheets.iter().enumerate() {
        let mut data = String::new();
        for (r, row) in rows.iter().enumerate() {
            data.push_str(&format!("<row r=\"{}\">", r + 1));
            for (c, cell) in row.iter().enumerate() {
                let at = format!("{}{}", column(c), r + 1);
                match cell {
                    Cell::Number(n) => data.push_str(&format!("<c r=\"{at}\"><v>{n}</v></c>")),
                    Cell::Text(t) => data.push_str(&format!(
                        "<c r=\"{at}\" t=\"inlineStr\"><is><t>{}</t></is></c>",
                        escape(t)
                    )),
                    Cell::Bool(b) => data.push_str(&format!("<c r=\"{at}\" t=\"b\"><v>{}</v></c>", u8::from(*b))),
                    Cell::Empty => {}
                }
            }
            data.push_str("</row>");
        }
        members.push((
            format!("xl/worksheets/sheet{}.xml", i + 1),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>{data}</sheetData></worksheet>"),
        ));
    }
    let mut archive = Vec::new();
    let mut directory = Vec::new();
    for (name, text) in &members {
        let (data, offset) = (text.as_bytes(), archive.len() as u32);
        let fixed = |signature: u32, central: bool| {
            let mut head = signature.to_le_bytes().to_vec();
            if central {
                head.extend([20, 0]);
            }
            head.extend([20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
            head.extend(crc32(data).to_le_bytes());
            head.extend((data.len() as u32).to_le_bytes());
            head.extend((data.len() as u32).to_le_bytes());
            head.extend((name.len() as u16).to_le_bytes());
            head.extend([0, 0]);
            head
        };
        archive.extend(fixed(0x0403_4b50, false));
        archive.extend(name.as_bytes());
        archive.extend(data);
        directory.extend(fixed(0x0201_4b50, true));
        directory.extend([0; 10]);
        directory.extend(offset.to_le_bytes());
        directory.extend(name.as_bytes());
    }
    let directory_at = archive.len() as u32;
    let count = (members.len() as u16).to_le_bytes();
    archive.extend(&directory);
    archive.extend([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
    archive.extend(count);
    archive.extend(count);
    archive.extend((directory.len() as u32).to_le_bytes());
    archive.extend(directory_at.to_le_bytes());
    archive.extend([0, 0]);
    std::fs::write(path, archive).unwrap();
}
