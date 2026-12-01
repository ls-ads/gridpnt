//! The SQL dialects with a profile of their own, and which profile reads
//! each dialect of `dialect::DIALECTS`. (D-052)
//!
//! To add a dialect: write `dialects/<family>.rs` with a `Profile` (and a
//! `Grammar` if its grammar goes beyond the shared one), declare it below,
//! and route its `DIALECTS` ids to it in `for_dialect`. A dialect whose
//! answers need more than its grammar (Cosmos DB's container fields, SOQL's
//! relationships) has a `Tailored` service, routed in `service`. Nothing
//! else in the SQL engine changes.

pub mod db2;
pub mod duckdb;
pub mod firebird;
pub mod generic;
pub mod hana;
pub mod mysql;
pub mod oracle;
pub mod postgres;
pub mod procedural;
pub mod sqlite;
pub mod teradata;
pub mod tsql;

// The analytic engines of wave L4, and what they share.
pub mod analytic;
pub mod clickhouse;
pub mod googlesql;
pub mod redshift;
pub mod snowflake;
pub mod spark;
pub mod trino;

// The SQL-like languages and the stores of wave L5, and what they share.
pub mod calcite;
pub mod cosmos;
pub mod cql;
pub mod datafusion;
pub mod dremio;
pub mod druid;
pub mod forms;
pub mod influxql;
pub mod opensearch;
pub mod partiql;
pub mod pinot;
pub mod questdb;
pub mod solr;
pub mod soql;
pub mod sqlpp;
pub mod tailored;
pub mod tdengine;

use super::profile::Profile;
use crate::lsp::dialect::Dialect;
use crate::lsp::service::LanguageService;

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
        // SQL Server, Azure SQL, Fabric, Synapse and Dataverse.
        "tsql" => &tsql::TSQL,
        "oracle" => &oracle::ORACLE,
        "db2" => &db2::DB2,
        "hana" => &hana::HANA,
        "teradata" => &teradata::TERADATA,
        "firebird" => &firebird::FIREBIRD,
        // Wave L4's analytic engines.
        "snowflake" => &snowflake::SNOWFLAKE,
        // BigQuery and Spanner's GoogleSQL databases.
        "googlesql" => &googlesql::GOOGLESQL,
        // Databricks, Spark's Thrift server, Hive and Impala.
        "spark" => &spark::SPARK,
        // Trino, Presto, Athena and Starburst.
        "trino" => &trino::TRINO,
        "redshift" => &redshift::REDSHIFT,
        "clickhouse" => &clickhouse::CLICKHOUSE,
        "druid" => &druid::DRUID,
        "pinot" => &pinot::PINOT,
        "dremio" => &dremio::DREMIO,
        "solr" => &solr::SOLR,
        "opensearch" => &opensearch::OPENSEARCH,
        // InfluxDB 3's SQL.
        "datafusion" => &datafusion::DATAFUSION,
        "questdb" => &questdb::QUESTDB,
        "tdengine" => &tdengine::TDENGINE,
        // Couchbase's SQL++ (N1QL).
        "sqlpp" => &sqlpp::SQLPP,
        "cosmos" => &cosmos::COSMOS,
        // Cassandra, ScyllaDB and YugabyteDB's YCQL.
        "cql" => &cql::CQL,
        // DynamoDB's PartiQL.
        "partiql" => &partiql::PARTIQL,
        "influxql" => &influxql::INFLUXQL,
        // Salesforce.
        "soql" => &soql::SOQL,
        _ => &generic::UNCHECKED,
    }
}

/// The service of a dialect that tailors the SQL service's answers, if
/// it does.
pub fn service(id: &str) -> Option<&'static dyn LanguageService> {
    let service: &'static dyn LanguageService = match id {
        "druid" => &druid::SERVICE,
        "pinot" => &pinot::SERVICE,
        "dremio" => &dremio::SERVICE,
        "solr" => &solr::SERVICE,
        "opensearch" => &opensearch::SERVICE,
        "datafusion" => &datafusion::SERVICE,
        "questdb" => &questdb::SERVICE,
        "tdengine" => &tdengine::SERVICE,
        "sqlpp" => &sqlpp::SERVICE,
        "cosmos" => &cosmos::SERVICE,
        "cql" => &cql::SERVICE,
        "partiql" => &partiql::SERVICE,
        "influxql" => &influxql::SERVICE,
        "soql" => &soql::SERVICE,
        _ => return None,
    };
    Some(service)
}

/// Every profile, for tests and for checking their word lists.
pub fn all() -> [&'static Profile; 32] {
    [
        &generic::GENERIC,
        &generic::UNCHECKED,
        &postgres::POSTGRES,
        &mysql::MYSQL,
        &sqlite::SQLITE,
        &duckdb::DUCKDB,
        &tsql::TSQL,
        &oracle::ORACLE,
        &db2::DB2,
        &hana::HANA,
        &teradata::TERADATA,
        &firebird::FIREBIRD,
        &snowflake::SNOWFLAKE,
        &googlesql::GOOGLESQL,
        &spark::SPARK,
        &trino::TRINO,
        &redshift::REDSHIFT,
        &clickhouse::CLICKHOUSE,
        &druid::DRUID,
        &pinot::PINOT,
        &dremio::DREMIO,
        &solr::SOLR,
        &opensearch::OPENSEARCH,
        &datafusion::DATAFUSION,
        &questdb::QUESTDB,
        &tdengine::TDENGINE,
        &sqlpp::SQLPP,
        &cosmos::COSMOS,
        &cql::CQL,
        &partiql::PARTIQL,
        &influxql::INFLUXQL,
        &soql::SOQL,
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
    fn every_sql_dialect_has_a_profile_and_only_those_with_their_own_are_checked() {
        for dialect in crate::lsp::dialect::DIALECTS {
            let profile = for_dialect(dialect);
            let own = matches!(
                dialect.id,
                "generic" | "postgres" | "mysql" | "sqlite" | "access" | "duckdb"
                // and wave L3's
                | "tsql" | "oracle" | "db2" | "hana" | "teradata" | "firebird"
                // and wave L5's
                | "druid" | "pinot" | "dremio" | "solr" | "opensearch" | "datafusion" | "questdb"
                | "tdengine" | "sqlpp" | "cosmos" | "cql" | "partiql" | "influxql" | "soql"
                // and wave L4's
                | "snowflake" | "googlesql" | "spark" | "trino" | "redshift" | "clickhouse"
            );
            assert_eq!(profile.checked, own, "{}", dialect.id);
        }
    }
}
