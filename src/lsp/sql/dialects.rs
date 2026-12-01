//! The SQL dialects with a profile of their own, and which profile reads
//! each dialect of `dialect::DIALECTS`. (D-052)
//!
//! To add a dialect: write `dialects/<family>.rs` with a `Profile` (and a
//! `Grammar` if its grammar goes beyond the shared one), declare it below,
//! and route its `DIALECTS` ids to it in `for_dialect`. Nothing else in
//! the SQL engine changes.

pub mod duckdb;
pub mod generic;
pub mod mysql;
pub mod postgres;
pub mod sqlite;

use super::profile::Profile;
use crate::lsp::dialect::Dialect;

/// The profile that reads documents in `dialect`. A SQL dialect without a
/// profile of its own yet is read with the generic grammar, unchecked
/// (see `Profile::checked`).
pub fn for_dialect(dialect: &Dialect) -> &'static Profile {
    profile(dialect.id)
}

/// The profile for a `DIALECTS` id.
pub fn profile(id: &str) -> &'static Profile {
    match id {
        "generic" => &generic::GENERIC,
        // PostgreSQL and the engines that speak its dialect: CockroachDB,
        // YugabyteDB, TimescaleDB, Materialize, RisingWave, CrateDB, ...
        "postgres" => &postgres::POSTGRES,
        // MySQL, MariaDB, TiDB, SingleStore, StarRocks, Doris, Vitess, ...
        "mysql" => &mysql::MYSQL,
        // SQLite, libSQL, D1, rqlite, and Access, whose queries run in
        // SQLite.
        "sqlite" | "access" => &sqlite::SQLITE,
        // DuckDB, MotherDuck, DuckLake, Iceberg, Delta Sharing and files.
        "duckdb" => &duckdb::DUCKDB,
        _ => &generic::UNCHECKED,
    }
}

/// Every profile, for tests and for checking their word lists.
pub fn all() -> [&'static Profile; 6] {
    [
        &generic::GENERIC,
        &generic::UNCHECKED,
        &postgres::POSTGRES,
        &mysql::MYSQL,
        &sqlite::SQLITE,
        &duckdb::DUCKDB,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_lists_are_sorted_upper_case_for_lookup() {
        for profile in all() {
            for (what, list) in [("reserved", profile.reserved), ("clause_words", profile.clause_words)] {
                for pair in list.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "{} {what}: {} before {}",
                        profile.id,
                        pair[0],
                        pair[1]
                    );
                }
                for word in list {
                    assert_eq!(word.to_ascii_uppercase(), *word, "{} {what}", profile.id);
                }
            }
        }
    }

    #[test]
    fn every_sql_dialect_has_a_profile_and_only_the_l2_ones_are_checked() {
        for dialect in crate::lsp::dialect::DIALECTS {
            let profile = for_dialect(dialect);
            let own = matches!(
                dialect.id,
                "generic" | "postgres" | "mysql" | "sqlite" | "access" | "duckdb"
            );
            assert_eq!(profile.checked, own, "{}", dialect.id);
        }
    }
}
