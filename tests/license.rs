//! gridpnt is licensed GPL-3.0-only (ENG-009, D-005): the package says so
//! and the LICENSE file is that licence's text, so changing either alone
//! fails here.

use std::fs;

#[test]
fn the_package_and_its_licence_file_say_gpl_3_0_only() {
    let manifest = fs::read_to_string("Cargo.toml").unwrap();
    assert!(
        manifest
            .lines()
            .any(|line| line.trim() == r#"license = "GPL-3.0-only""#),
        "Cargo.toml must declare license = \"GPL-3.0-only\""
    );
    let licence = fs::read_to_string("LICENSE").unwrap();
    assert!(
        licence.contains("GNU GENERAL PUBLIC LICENSE") && licence.contains("Version 3, 29 June 2007"),
        "LICENSE must be the GNU GPL version 3 text"
    );
}
