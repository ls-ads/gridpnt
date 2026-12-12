//! Stand-ins for the mdbtools programs: shell scripts that answer as
//! mdbtools 1.0 does, so the Access backend's own work (listing, loading,
//! typing, refusing) is tested without mdbtools or an Access file. Unix
//! only, since they are shell scripts. Each export is logged, so a test can
//! see which tables were read.

#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A value only the "file" holds.
pub const SERVER_SECRET: &str = "CANARY_ACCESS_SERVER_SIDE_42";

/// Write `body` as an executable shell script, `dir/name`.
///
/// A child process writes the file, not this one. Other tests in the same
/// binary start programs at any moment, and a program started while this
/// process had the script open for writing inherits that open file until it
/// gets going; running the script meanwhile fails with "Text file busy"
/// (ETXTBSY). Writing under another name and renaming it into place does
/// not help, since the rename keeps the same file, still open. A child's
/// open files are all closed once it has exited, and nothing this process
/// starts can inherit them.
fn script(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\"", "sh"])
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(format!("#!/bin/sh\n{body}").as_bytes()).unwrap();
    // Closing the pipe ends the file, and `cat` with it.
    drop(stdin);
    assert!(writer.wait().unwrap().success(), "writing {}", path.display());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Write the fake programs into `dir/bin` and an empty `dir/shop.mdb`;
/// returns (tools directory, file).
pub fn install(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = dir.join("exports.log");
    script(
        &bin,
        "mdb-tables",
        "printf 'people\\nnumbers\\nOrder Details\\nslow\\nnotes\\nwe\"ird\\n'\n",
    );
    script(
        &bin,
        "mdb-schema",
        "printf 'CREATE TABLE `people`\\n (\\n\\t`id`\\t\\t\\tINTEGER, \\n\\t`name`\\t\\t\\tvarchar, \\n\\t`score`\\t\\t\\tREAL, \\n\\t`photo`\\t\\t\\tBLOB, \\n\\t`missing`\\t\\t\\tvarchar\\n);\\n'\n",
    );
    let numbers: String = (0..20).map(|n| format!("{n}\\n")).collect();
    script(
        &bin,
        "mdb-export",
        &format!(
            "for last; do :; done\necho \"$last\" >> '{log}'\ncase \"$last\" in\n\
             people) printf 'id,name,score,photo,missing\\n1,\"Ada\",9.5,,\\n2,\"Lin \"\"the\"\" Lee\",7.25,\"DEAD\",\\n3,\"{SERVER_SECRET}\",1,,\\n' ;;\n\
             numbers) printf 'n\\n{numbers}' ;;\n\
             'Order Details') printf 'OrderID,Qty\\n1,5\\n2,7\\n' ;;\n\
             notes) printf 'id,notes\\n1,\"line one\\nline two\"\\n' ;;\n\
             slow) sleep 30; printf 'n\\n1\\n' ;;\n\
             *) echo \"Error: Table $last does not exist in this database.\" >&2; exit 1 ;;\n\
             esac\n",
            log = log.display()
        ),
    );
    let file = dir.join("shop.mdb");
    fs::write(&file, b"not really an Access file").unwrap();
    // These stand-ins are the only mdbtools gridpnt may start in this test
    // process (src/host_program.rs).
    gridpnt::host_program::allow_for_tests(&bin);
    (bin, file)
}

/// The tables exported so far, in order.
pub fn exports(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("exports.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}
