//! `gridpnt erd` through the command line, on SQLite and DuckDB files with
//! declared keys. (MODEL-001)

#[path = "common/duckdb.rs"]
mod cli;

use std::path::Path;
use std::process::Output;

use cli::Dir;

/// Run `gridpnt erd ARGS` with an empty configuration in `dir`, so that
/// your own connections stay out of it.
fn erd(dir: &Path, args: &[&str]) -> Output {
    // The real DuckDB, if installed, is the only program gridpnt may start.
    let isolated = cli::isolated::Isolated::new("erd");
    isolated.real("duckdb");
    isolated
        .gridpnt()
        .arg("erd")
        .args(args)
        .env("XDG_CONFIG_HOME", dir)
        .env("APPDATA", dir)
        .output()
        .expect("gridpnt runs")
}

/// What a successful run printed.
fn printed(output: Output) -> String {
    assert!(
        output.status.success(),
        "gridpnt erd failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("the diagram is UTF-8")
}

/// What a refused run said, having printed nothing else.
fn refused(output: Output) -> String {
    assert!(!output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap().trim_end().to_string()
}

#[test]
fn a_sqlite_file_draws_its_declared_keys() {
    let dir = Dir::new("sqlite");
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("shop.db");
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch(
            r#"CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL, "first name" TEXT);
               CREATE TABLE regions (code TEXT PRIMARY KEY);
               CREATE TABLE orders (
                   id INTEGER PRIMARY KEY,
                   customer_id INTEGER NOT NULL REFERENCES customers(id),
                   region_code TEXT REFERENCES regions,
                   total DECIMAL(10, 2)
               );
               CREATE TABLE order_items (
                   order_id INTEGER NOT NULL REFERENCES orders(id),
                   line INTEGER NOT NULL,
                   PRIMARY KEY (order_id, line)
               );
               CREATE TABLE profiles (customer_id INTEGER PRIMARY KEY REFERENCES customers(id));
               CREATE TABLE "team's notes" (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES "team's notes"(id), body);
               CREATE VIEW recent_orders AS SELECT id, customer_id FROM orders;"#,
        )
        .unwrap();
    let file = file.to_str().unwrap();

    // Two tables: the key between them is drawn, and the one to a table
    // left out is noted on its column.
    assert_eq!(
        printed(erd(&dir.0, &[file, "orders", "customers"])),
        r#"erDiagram
    %% 1 foreign key points at a table outside this diagram; its column says where.
    orders {
        integer id PK
        integer customer_id FK
        text region_code FK "-> regions"
        decimal(10_2) total
    }
    customers {
        integer id PK
        text email
        text first_name "first name"
    }
    customers ||..o{ orders : "customer_id"
"#
    );

    // With no names, every table of a database that has no schemas; its
    // views are left out.
    assert_eq!(
        printed(erd(&dir.0, &[file])),
        r#"erDiagram
    customers {
        integer id PK
        text email
        text first_name "first name"
    }
    order_items {
        integer order_id PK, FK
        integer line PK
    }
    orders {
        integer id PK
        integer customer_id FK
        text region_code FK
        decimal(10_2) total
    }
    profiles {
        integer customer_id PK, FK
    }
    regions {
        text code PK
    }
    "team's notes" {
        integer id PK
        integer parent_id FK
        untyped body
    }
    orders ||--o{ order_items : "order_id"
    customers ||..o{ orders : "customer_id"
    regions |o..o{ orders : "region_code"
    customers ||--o| profiles : "customer_id"
    "team's notes" |o..o{ "team's notes" : "parent_id"
"#
    );

    // A view can be named; it declares no keys, and the diagram says so.
    assert_eq!(
        printed(erd(&dir.0, &[file, "recent_orders"])),
        "erDiagram
    %% No foreign keys are declared on this table, so no relationships are drawn.
    recent_orders {
        integer id
        integer customer_id
    }
"
    );

    assert_eq!(
        refused(erd(&dir.0, &[file, "orders", "nope"])),
        "gridpnt: no table or view called nope"
    );
    assert_eq!(
        refused(erd(&dir.0, &[file, "--schema", "main"])),
        "gridpnt: no schema called main"
    );
    let usage = "gridpnt: usage: gridpnt erd <connection|file> [--schema NAME] [TABLE...]; see gridpnt erd --help";
    // Bare `gridpnt erd` names the command it now is.
    assert_eq!(
        refused(erd(&dir.0, &[])),
        "gridpnt: usage: gridpnt erd show TARGET ...; see gridpnt --help"
    );
    assert_eq!(refused(erd(&dir.0, &[file, "--schema"])), usage);
    assert_eq!(refused(erd(&dir.0, &[file, "--tables", "orders"])), usage);
}

#[test]
fn a_duckdb_file_draws_a_schema_and_tables_across_schemas() {
    let Some(dir) = cli::workspace("duckdb") else { return };
    let file = dir.0.join("shop.duckdb");
    cli::setup(
        &file,
        r#"CREATE SCHEMA sales;
        CREATE TABLE customers (id INTEGER PRIMARY KEY, email VARCHAR NOT NULL);
        CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id), total DECIMAL(10,2));
        CREATE TABLE parent ("key,1" INT, b INT, PRIMARY KEY ("key,1", b));
        CREATE TABLE child (id INTEGER PRIMARY KEY, x INT NOT NULL, y INT, FOREIGN KEY (x, y) REFERENCES parent ("key,1", b));
        CREATE TABLE sales.regions (code VARCHAR PRIMARY KEY);
        CREATE TABLE sales.targets (region VARCHAR REFERENCES sales.regions(code), amount DOUBLE);
        CREATE VIEW recent AS SELECT * FROM orders;"#,
    );
    let file = file.to_str().unwrap();

    // Every table of one schema. A composite key is one line, named by
    // both of its columns.
    assert_eq!(
        printed(erd(&dir.0, &[file, "--schema", "main"])),
        r#"erDiagram
    child {
        integer id PK
        integer x FK
        integer y FK
    }
    customers {
        integer id PK
        varchar email
    }
    orders {
        integer id PK
        integer customer_id FK
        decimal(10_2) total
    }
    parent {
        integer key_1 PK "key,1"
        integer b PK
    }
    parent |o..o{ child : "x, y"
    customers ||..o{ orders : "customer_id"
"#
    );

    // Tables from two schemas go by their schema and name.
    assert_eq!(
        printed(erd(
            &dir.0,
            &[file, "main.orders", "main.customers", "sales.regions", "sales.targets"]
        )),
        r#"erDiagram
    "main.orders" {
        integer id PK
        integer customer_id FK
        decimal(10_2) total
    }
    "main.customers" {
        integer id PK
        varchar email
    }
    "sales.regions" {
        varchar code PK
    }
    "sales.targets" {
        varchar region FK
        double amount
    }
    "main.customers" ||..o{ "main.orders" : "customer_id"
    "sales.regions" |o..o{ "sales.targets" : "region"
"#
    );

    // With --schema, names are inside it.
    assert_eq!(
        printed(erd(&dir.0, &[file, "--schema=sales", "targets"])),
        r#"erDiagram
    %% 1 foreign key points at a table outside this diagram; its column says where.
    targets {
        varchar region FK "-> regions.code"
        double amount
    }
"#
    );

    assert_eq!(
        refused(erd(&dir.0, &[file])),
        "gridpnt: name the tables to draw, or a schema with --schema (main, sales)"
    );
    assert_eq!(
        refused(erd(&dir.0, &[file, "orders"])),
        "gridpnt: no table or view called orders; name it with its schema, as in schema.table, or use --schema"
    );
}
