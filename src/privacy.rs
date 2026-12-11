//! The privacy and audit boundary between gridpnt's core and `gridpnt mcp`.
//! (AGENT-005, AGENT-006, AGENT-008, D-024)
//!
//! All MCP tool calls go through `AgentSession`. When `policy.privacy` is on
//! (the default):
//!
//! - no `Value` from a query ever crosses into an MCP return type;
//! - no raw database error string ever crosses into an MCP error or the audit
//!   log — database errors map exclusively to fixed static category strings;
//! - catalog comments are stripped unless `policy.comments` is enabled;
//! - columns a backend names after stored values (a spreadsheet's header
//!   row, a key-value store's keys) are shown by position, in query results
//!   and in the catalog alike;
//! - `PIVOT` is refused in free-form queries so cell values cannot become
//!   column names;
//! - `run_query` can be disabled completely with `policy.queries = false`.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Instant;

use serde::Serialize;

use crate::audit::{self, AuditEntry, AuditLog};
use crate::backend::{Backend, CatalogNode, NodeKind, ResultSet, Value};
use crate::cache::CatalogCache;
use crate::config::AgentPolicy;
use crate::profile::{DuplicateCheck, KeyCheck, TableProfile};
use crate::review::ReviewStore;
use crate::{exec, guard, profile, worker};

/// Most rows returned by `run_query` when privacy mode is explicitly turned
/// off, to keep MCP responses compact (AGENT-008).
pub const MCP_ROW_CAP: usize = 200;
/// Most characters returned per cell when privacy mode is explicitly turned off.
const MAX_CELL_CHARS: usize = 500;
pub const DEFAULT_LIST_LIMIT: usize = 100;
pub const MAX_LIST_LIMIT: usize = 500;
pub const DEFAULT_SEARCH_LIMIT: usize = 50;
pub const MAX_SEARCH_LIMIT: usize = 200;

/// An error safe to show to an MCP client and write to the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeError(String);

impl SafeError {
    /// An error originated by gridpnt itself (never containing database output).
    pub fn own(message: impl Into<String>) -> Self {
        SafeError(message.into())
    }

    /// Turn a backend error into a `SafeError`. In privacy mode, every branch
    /// returns a fixed static string so zero bytes of database error text can
    /// ever cross the boundary.
    pub fn from_backend(raw: &str, privacy: bool) -> Self {
        if !privacy {
            return SafeError(raw.to_string());
        }
        SafeError(scrub_backend_error(raw).to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SafeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Map a raw backend error to a fixed static message. Never copies any slice of
/// `raw`, so cell values quoted in database errors cannot leak.
fn scrub_backend_error(raw: &str) -> &'static str {
    if raw == "cancelled" {
        return "cancelled";
    }
    if raw.starts_with("timed out after ") {
        return "query timed out and was cancelled";
    }
    if let Some(rest) = raw.strip_prefix("[Redis ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("WRONGTYPE") => "database error: DATATYPE_MISMATCH (details withheld in privacy mode)",
            Some("NOPERM" | "READONLY") => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("NOAUTH" | "WRONGPASS") => "authentication failed (details withheld in privacy mode)",
            Some("LOADING" | "BUSY" | "OOM" | "TRYAGAIN") => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    if let Some(rest) = raw.strip_prefix("[MongoDB ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("Unauthorized" | "13") => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("AuthenticationFailed" | "18") => "authentication failed (details withheld in privacy mode)",
            Some("NamespaceNotFound" | "26") => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            Some("FailedToParse" | "9") => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            Some("BadValue" | "2") => "database error: INVALID_QUERY (details withheld in privacy mode)",
            Some("TypeMismatch" | "14" | "ConversionFailure" | "241") => {
                "database error: CAST_INVALID_INPUT (details withheld in privacy mode)"
            }
            Some("MaxTimeMSExpired" | "ExceededTimeLimit" | "50" | "262") => "query timed out and was cancelled",
            Some("Interrupted" | "11601") => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Azure Monitor errors carry `[AzureMonitor <code>]`, the innermost error
    // code or `http_<status>`, never the message. (DB-043)
    if let Some(rest) = raw.strip_prefix("[AzureMonitor ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some(code) if code.starts_with("Syntax") || code.starts_with("SYN") => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            Some(code) if code.starts_with("Semantic") || code.starts_with("SEM") => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            Some("BadArgumentError" | "BadRequest" | "http_400") => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            Some("PathNotFoundError" | "WorkspaceNotFoundError" | "ApplicationNotFoundError" | "http_404") => {
                "database error: SCHEMA_NOT_FOUND (details withheld in privacy mode)"
            }
            Some("InsufficientAccessError" | "Forbidden" | "http_403") => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            Some("AuthorizationRequiredError" | "InvalidTokenError" | "TokenExpired" | "http_401") => {
                "authentication failed (details withheld in privacy mode)"
            }
            Some("ThrottledError" | "TooManyRequests" | "http_429") => {
                "database error: RESOURCE_EXHAUSTED (details withheld in privacy mode)"
            }
            Some("GatewayTimeout" | "QueryTimeout" | "http_504") => "query timed out and was cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Kusto errors carry `[Kusto <code>]`, built from the error's code (the
    // innermost one, such as SEM0100) or `http_<status>`, never its message.
    if let Some(rest) = raw.strip_prefix("[Kusto ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("BadRequest_SyntaxError") => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            Some(code) if code.starts_with("SYN") => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            Some("BadRequest_TableNotExist" | "BadRequest_EntityNotFound") => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            Some("BadRequest_DatabaseNotExist") => {
                "database error: SCHEMA_NOT_FOUND (details withheld in privacy mode)"
            }
            Some("General_BadRequest" | "BadRequest_EntityNameIsNotValid") => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            Some(code) if code.starts_with("SEM") => "database error: INVALID_QUERY (details withheld in privacy mode)",
            Some("Forbidden" | "http_403") => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("Unauthorized" | "http_401") => "authentication failed (details withheld in privacy mode)",
            Some(
                "TooManyRequests"
                | "http_429"
                | "LimitsExceeded"
                | "LowMemoryCondition"
                | "E_LOW_MEMORY_CONDITION"
                | "E_RUNAWAY_QUERY"
                | "E_QUERY_RESULT_SET_TOO_LARGE"
                | "Payloadtoolarge"
                | "http_413",
            ) => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            Some("RequestExecutionTimeout" | "http_504") => "query timed out and was cancelled",
            Some(
                "Canceled" | "Cancelled" | "QueryCanceled" | "QueryCancelled" | "RequestCanceled" | "RequestCancelled",
            ) => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // gridpnt's own Cosmos DB messages about query text hold no database text.
    if let Some(own) = crate::backend::cosmos::GUIDANCE.iter().find(|own| **own == raw) {
        return own;
    }
    // Cosmos DB errors carry `[Cosmos <code>]`: a query error's `SC...` code,
    // the reply's `code`, or a name for the HTTP status, never its message.
    if let Some(rest) = raw.strip_prefix("[Cosmos ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some(code) if code.starts_with("SC") => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            Some("BadRequest") => "database error: INVALID_QUERY (details withheld in privacy mode)",
            Some("NotFound") => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            Some("Unauthorized") => "authentication failed (details withheld in privacy mode)",
            Some("Forbidden") => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("TooManyRequests") => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            Some("RequestTimeout") => "query timed out and was cancelled",
            Some("CrossPartitionQuery") => {
                "database error: INVALID_QUERY (Cosmos DB's gateway cannot run ORDER BY, TOP, OFFSET LIMIT, \
                 aggregates, DISTINCT or GROUP BY across partitions: filter on the partition key or simplify the query)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // The vendor code precedes all server-controlled prose. A malformed or
    // unknown prefix must not fall through to a different database's heuristics.
    if ["[Oracle ", "[Db2 ", "[HANA "]
        .iter()
        .any(|prefix| raw.starts_with(prefix))
    {
        return match raw.split_once(']').map(|(tag, _)| tag) {
            Some("[Oracle ORA-00942" | "[Db2 SQL-204" | "[HANA 259") => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            Some("[Oracle ORA-00904" | "[Db2 SQL-206" | "[HANA 260") => {
                "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)"
            }
            Some(
                "[Oracle ORA-00900" | "[Oracle ORA-00923" | "[Oracle ORA-00933" | "[Oracle ORA-00936" | "[Db2 SQL-104"
                | "[HANA 257",
            ) => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            Some(
                "[Oracle ORA-01722" | "[Oracle ORA-01830" | "[Oracle ORA-01843" | "[Oracle ORA-01858"
                | "[Oracle ORA-01861" | "[Db2 SQL-420" | "[Db2 SQL-302" | "[Db2 SQL-406" | "[HANA 339" | "[HANA 303"
                | "[HANA 314",
            ) => "database error: CAST_INVALID_INPUT (details withheld in privacy mode)",
            Some("[Oracle ORA-01476" | "[Db2 SQL-801" | "[HANA 304") => {
                "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)"
            }
            Some("[Oracle ORA-00918" | "[Db2 SQL-203" | "[HANA 268") => {
                "database error: AMBIGUOUS_REFERENCE (details withheld in privacy mode)"
            }
            Some("[Db2 SQL-440" | "[HANA 328") => {
                "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)"
            }
            Some(
                "[Oracle ORA-01031" | "[Oracle ORA-00990" | "[Oracle ORA-01950" | "[Db2 SQL-551" | "[Db2 SQL-552"
                | "[HANA 258",
            ) => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("[Oracle ORA-01017" | "[Oracle ORA-28000" | "[Db2 SQL-30082" | "[Db2 SQL-1403" | "[HANA 10") => {
                "authentication failed (details withheld in privacy mode)"
            }
            Some("[Oracle ORA-01013" | "[Db2 SQL-952" | "[HANA 139" | "[HANA 613") => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // DuckDB often quotes a value and echoes the SQL after the error class.
    // Even a string that looks like another engine's error code is just data there.
    // DuckDB's errors never start with `[`: an error with a vendor prefix is
    // decided by that prefix below, whatever its message says.
    if !raw.starts_with('[')
        && let Some((class, _)) = raw.split_once(':')
        && class.ends_with(" Error")
    {
        return match class {
            "Catalog Error" => "database error: CATALOG_ERROR (details withheld in privacy mode)",
            "Binder Error" => "database error: BINDER_ERROR (details withheld in privacy mode)",
            "Parser Error" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "Conversion Error" => "database error: CAST_INVALID_INPUT (details withheld in privacy mode)",
            "Permission Error" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Snowflake errors carry a fixed `[Snowflake <code>]` prefix before the
    // server message, so match only that prefix to prevent quoted cell values
    // from influencing the scrubbed category.
    if let Some(rest) = raw.strip_prefix("[Snowflake ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "002003" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "000904" | "002004" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "001003" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "100035" | "100037" | "100038" | "100040" | "100069" | "100071" => {
                "database error: CAST_INVALID_INPUT (details withheld in privacy mode)"
            }
            "100051" => "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)",
            "002028" => "database error: AMBIGUOUS_REFERENCE (details withheld in privacy mode)",
            "002139" | "002140" | "002141" => "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)",
            "003001" | "003003" | "003041" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "390100" | "390114" | "390144" | "390432" => "authentication failed (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // ClickHouse errors carry a fixed `[ClickHouse <code>]` prefix from the
    // `X-ClickHouse-Exception-Code` header, so classify strictly by code.
    if let Some(rest) = raw.strip_prefix("[ClickHouse ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "60" | "81" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "47" | "16" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "62" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "6" | "43" | "53" | "70" | "72" | "321" => {
                "database error: CAST_INVALID_INPUT (details withheld in privacy mode)"
            }
            "153" => "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)",
            "46" => "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)",
            "164" | "497" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "193" | "516" => "authentication failed (details withheld in privacy mode)",
            "159" => "query timed out and was cancelled",
            "394" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // BigQuery errors carry a fixed `[BigQuery <reason>]` prefix from the REST
    // error envelope or JobStatus.errorResult.reason, never inspecting cell text.
    if let Some(rest) = raw.strip_prefix("[BigQuery ")
        && let Some((reason, _)) = rest.split_once(']')
    {
        return match reason {
            "notFound" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "invalidQuery" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "accessDenied" | "billingNotEnabled" | "forbidden" => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            "authError" | "unauthorized" => "authentication failed (details withheld in privacy mode)",
            "bytesBilledLimitExceeded" | "quotaExceeded" | "rateLimitExceeded" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "stopped" => "cancelled",
            "timeout" => "query timed out and was cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    if raw.contains("will scan ") && raw.contains("on BigQuery") {
        return "query scan cost warning (confirm to proceed)";
    }
    // Cassandra and ScyllaDB errors carry the protocol's `[Cassandra <code>]`.
    if let Some(rest) = raw.strip_prefix("[Cassandra ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "2000" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "2200" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "2100" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "0100" => "authentication failed (details withheld in privacy mode)",
            "1000" | "1001" | "1200" | "1300" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Firebird errors carry the most specific code of the server's status
    // vector, `[Firebird <code>]`; the words after it may quote values.
    // (DB-054)
    if let Some(rest) = raw.strip_prefix("[Firebird ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "335544580" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "335544578" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "335544581" | "335544586" | "335544438" => {
                "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)"
            }
            "335544634" | "335544608" | "335544851" | "335544570" => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            "335544334" | "335544321" | "335544914" | "335544916" | "335544913" | "335544779" | "335544775" => {
                "database error: CAST_INVALID_INPUT (details withheld in privacy mode)"
            }
            "335544778" | "335544772" => "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)",
            "335544708" | "336003085" => "database error: AMBIGUOUS_REFERENCE (details withheld in privacy mode)",
            "335544352" | "335544361" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "335544472" | "335545106" => "authentication failed (details withheld in privacy mode)",
            "335544381" | "335544676" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            "335545127" | "335545128" | "335545129" => "query timed out and was cancelled",
            "335544794" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Neo4j errors carry the server's status code, `[Neo4j Neo.<Class>.<Category>.<Title>]`.
    if let Some(rest) = raw.strip_prefix("[Neo4j ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "Neo.ClientError.Statement.SyntaxError" => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            "Neo.ClientError.Database.DatabaseNotFound" => {
                "database error: SCHEMA_NOT_FOUND (details withheld in privacy mode)"
            }
            "Neo.ClientError.Procedure.ProcedureNotFound" | "Neo.ClientError.Statement.UnknownFunction" => {
                "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)"
            }
            "Neo.ClientError.Statement.ArithmeticError" => {
                "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)"
            }
            "Neo.ClientError.Statement.TypeError" => {
                "database error: CAST_INVALID_INPUT (details withheld in privacy mode)"
            }
            "Neo.ClientError.Security.Unauthorized"
            | "Neo.ClientError.Security.AuthenticationRateLimit"
            | "Neo.ClientError.Security.CredentialsExpired" => {
                "authentication failed (details withheld in privacy mode)"
            }
            "Neo.ClientError.Security.Forbidden"
            | "Neo.ClientError.Security.AuthorizationExpired"
            | "Neo.ClientError.Statement.AccessMode" => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            "Neo.ClientError.Transaction.TransactionTimedOut"
            | "Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration"
            | "Neo.TransientError.General.MemoryPoolOutOfMemoryError"
            | "Neo.TransientError.General.OutOfMemoryError" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "Neo.ClientError.Transaction.Terminated" | "Neo.TransientError.Transaction.Terminated" => "cancelled",
            code if code.starts_with("Neo.ClientError.Statement.") => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // DynamoDB errors carry the exception name, `[DynamoDB <ExceptionName>]`.
    if let Some(rest) = raw.strip_prefix("[DynamoDB ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "ValidationException" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "ResourceNotFoundException" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "AccessDeniedException" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "UnrecognizedClientException"
            | "InvalidSignatureException"
            | "MissingAuthenticationTokenException"
            | "ExpiredTokenException"
            | "IncompleteSignatureException" => "authentication failed (details withheld in privacy mode)",
            "ProvisionedThroughputExceededException"
            | "ThrottlingException"
            | "RequestLimitExceeded"
            | "LimitExceededException" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Cloudflare D1 errors carry Cloudflare's numeric code, `[D1 <code>]`.
    if let Some(rest) = raw.strip_prefix("[D1 ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "7500" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "10000" | "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_429" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Druid errors carry `[Druid <code>]`: Druid's error category (such as
    // INVALID_INPUT), a fixed name for an older release's error, or
    // `http_<status>`.
    if let Some(rest) = raw.strip_prefix("[Druid ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "SQL_PARSE_FAILED" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "INVALID_INPUT" | "PLAN_VALIDATION_FAILED" | "UNSUPPORTED" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "NOT_FOUND" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "UNAUTHORIZED" | "http_401" => "authentication failed (details withheld in privacy mode)",
            "FORBIDDEN" | "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "CAPACITY_EXCEEDED" | "RESOURCE_LIMIT_EXCEEDED" | "http_429" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "TIMEOUT" | "http_504" => "query timed out and was cancelled",
            "CANCELED" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Pinot errors carry `[Pinot <code>]`: Pinot's numeric query error code,
    // or `http_<status>`.
    if let Some(rest) = raw.strip_prefix("[Pinot ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "150" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "190" | "230" | "410" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "700" | "710" | "720" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "180" | "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "211" | "245" | "429" | "http_429" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "240" | "250" | "400" => "query timed out and was cancelled",
            "205" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Dremio errors carry `[Dremio <code>]`: a fixed name for a failed job's
    // kind (PARSE, NOT_FOUND, FUNCTION ...), CANCELED, or `http_<status>`.
    if let Some(rest) = raw.strip_prefix("[Dremio ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "PARSE" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "NOT_FOUND" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "VALIDATION" | "FUNCTION" | "UNSUPPORTED_OPERATION" | "PLAN" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "PERMISSION" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "RESOURCE" | "OUT_OF_MEMORY" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "http_400" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "http_404" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_429" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            "CANCELED" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Teradata errors carry `[Teradata <code>]`: the database's numeric
    // error code, or `http_<status>` from the Query Service.
    if let Some(rest) = raw.strip_prefix("[Teradata ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "3706" | "3707" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "3802" => "database error: SCHEMA_NOT_FOUND (details withheld in privacy mode)",
            "3807" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "3810" | "5628" | "3504" | "3534" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "3523" | "3524" | "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "8017" | "http_401" => "authentication failed (details withheld in privacy mode)",
            "2646" | "http_412" | "http_429" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Hive, Spark and Impala errors carry `[<engine> <code>]`: the SQLSTATE
    // (or Hive's numeric code), `auth` for a failed SASL login, CANCELED,
    // `thrift` for a protocol error, or `http_<status>`.
    if let Some(rest) = ["[Hive ", "[Spark ", "[Impala "]
        .iter()
        .find_map(|p| raw.strip_prefix(p))
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "42S02" | "42P01" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "42703" | "42S22" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "42601" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "22018" => "database error: CAST_INVALID_INPUT (details withheld in privacy mode)",
            "22012" => "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)",
            "42000" | "42S12" | "42883" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "28000" | "auth" | "http_401" => "authentication failed (details withheld in privacy mode)",
            "42501" | "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "57014" | "CANCELED" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Prometheus and VictoriaMetrics errors carry `[<engine> <errorType>]`:
    // the API's error type (bad_data, timeout ...) or `http_<status>`.
    if let Some(rest) = ["[Prometheus ", "[VictoriaMetrics "]
        .iter()
        .find_map(|p| raw.strip_prefix(p))
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "bad_data" | "http_400" | "http_422" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "timeout" | "http_503" => "query timed out and was cancelled",
            "canceled" => "cancelled",
            "cost_limit" | "http_429" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Loki and VictoriaLogs errors carry `[Loki <kind>]` and
    // `[VictoriaLogs <kind>]`: the reply's `errorType` (Loki's query frontend)
    // or `http_<status>`, never the message. (DB-044)
    if let Some(rest) = ["[Loki ", "[VictoriaLogs "].iter().find_map(|p| raw.strip_prefix(p))
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "bad_data" | "http_400" | "http_422" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "timeout" | "http_504" => "query timed out and was cancelled",
            "canceled" | "http_499" => "cancelled",
            "http_429" | "http_503" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Solr errors carry `[Solr <kind>]`: the root exception's class name, a
    // name read from the shape of an SQL handler message, or `http_<status>`.
    // (DB-047)
    if let Some(rest) = raw.strip_prefix("[Solr ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "SyntaxError" | "ParseException" | "SqlParseException" | "parse_error" => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            "not_found" | "http_404" | "bad_collection" => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            "http_400" | "sql_error" | "NumberFormatException" | "IllegalArgumentException" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_429" | "http_503" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Delta Sharing errors carry `[DeltaSharing <errorCode>]` or
    // `http_<status>`. (DB-048)
    if let Some(rest) = raw.strip_prefix("[DeltaSharing ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "RESOURCE_DOES_NOT_EXIST" | "http_404" => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            "INVALID_PARAMETER_VALUE" | "http_400" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "UNAUTHENTICATED" | "http_401" => "authentication failed (details withheld in privacy mode)",
            "PERMISSION_DENIED" | "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_429" | "http_503" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Access errors: mdbtools' complaints, and gridpnt's own messages about
    // mdbtools, which hold no database text. (DB-050)
    if let Some(rest) = raw.strip_prefix("[Access ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "no_mdbtools" => {
                "reading Access files needs the mdbtools programs (apt install mdbtools, dnf install mdbtools, brew install mdbtools)"
            }
            "too_large" => "the tables this query names are too large to load (256 MiB)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // SPARQL errors carry `[SPARQL http_<status>]` (endpoints answer with
    // text, not codes) or a fixed name gridpnt gives. (DB-053)
    if let Some(rest) = raw.strip_prefix("[SPARQL ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "http_400" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_404" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "http_408" | "http_504" => "query timed out and was cancelled",
            "http_429" | "http_503" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // gridpnt's own Solr messages hold no database text.
    for own in [crate::backend::solr::NEEDS_COLLECTION, crate::backend::solr::NO_SQL] {
        if raw == own {
            return own;
        }
    }
    // etcd errors carry `[etcd <kind>]`: the gRPC status the gateway
    // reports, by name, `auth_failed` for a refused sign-in, or
    // `http_<status>`. (DB-052)
    if let Some(rest) = raw.strip_prefix("[etcd ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("InvalidArgument" | "OutOfRange" | "FailedPrecondition" | "http_400") => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            Some("NotFound" | "http_404") => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            Some("Unauthenticated" | "auth_failed" | "http_401") => {
                "authentication failed (details withheld in privacy mode)"
            }
            Some("PermissionDenied" | "http_403") => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            Some("ResourceExhausted" | "Unavailable" | "http_429" | "http_503") => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            Some("DeadlineExceeded" | "http_504") => "query timed out and was cancelled",
            Some("Canceled") => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Azure Table errors carry `[AzureTable <code>]`: the service's error
    // code or `http_<status>`. (DB-052)
    if let Some(rest) = raw.strip_prefix("[AzureTable ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("TableNotFound" | "ResourceNotFound" | "bad_table" | "http_404") => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            Some(
                "InvalidInput"
                | "InvalidQueryParameterValue"
                | "OutOfRangeInput"
                | "OutOfRangeQueryParameterValue"
                | "PropertyNameInvalid"
                | "InvalidResourceName"
                | "NotImplemented"
                | "http_400"
                | "http_501",
            ) => "database error: INVALID_QUERY (details withheld in privacy mode)",
            Some("AuthenticationFailed" | "InvalidAuthenticationInfo" | "NoAuthenticationInformation" | "http_401") => {
                "authentication failed (details withheld in privacy mode)"
            }
            Some(
                "AuthorizationFailure"
                | "AuthorizationPermissionMismatch"
                | "AuthorizationResourceTypeMismatch"
                | "AuthorizationServiceMismatch"
                | "AuthorizationSourceIPMismatch"
                | "InsufficientAccountPermissions"
                | "Forbidden"
                | "http_403",
            ) => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("ServerBusy" | "TooManyRequests" | "http_429" | "http_503") => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            Some("OperationTimedOut" | "http_408" | "http_504") => "query timed out and was cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // TDengine errors carry `[TDengine <code>]`: the error code as its
    // documentation writes it (0x2600), or `http_<status>`. (DB-052)
    if let Some(rest) = raw.strip_prefix("[TDengine ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("0x2600" | "0x2601") => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            Some("0x2602") => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            Some("0x2603" | "0x0362" | "0x0603" | "http_404") => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            Some("0x0388" | "bad_database") => "database error: SCHEMA_NOT_FOUND (details withheld in privacy mode)",
            Some("http_400") => "database error: INVALID_QUERY (details withheld in privacy mode)",
            Some("0x0351" | "0x0357" | "http_401") => "authentication failed (details withheld in privacy mode)",
            Some("0x0303" | "0x2644" | "http_403") => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            Some("http_429" | "http_503") => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // rqlite errors carry `[rqlite <kind>]`: a name read from the shape of
    // SQLite's message, or `http_<status>`. (DB-052)
    if let Some(rest) = raw.strip_prefix("[rqlite ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("no_such_table") => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            Some("no_such_column") => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            Some("no_such_function") => "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)",
            Some("syntax_error") => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            Some("sql_error" | "http_400") => "database error: INVALID_QUERY (details withheld in privacy mode)",
            Some("http_401") => "authentication failed (details withheld in privacy mode)",
            Some("read_only" | "http_403") => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("http_429" | "http_503") => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Meilisearch errors carry `[Meilisearch <code>]`: the reply's own error
    // code or `http_<status>`. (DB-052)
    if let Some(rest) = raw.strip_prefix("[Meilisearch ") {
        return match rest.split_once(']').map(|(code, _)| code) {
            Some("index_not_found" | "bad_index" | "http_404") => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            Some(code) if code.starts_with("invalid_search_") => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            Some("bad_request" | "http_400") => "database error: INVALID_QUERY (details withheld in privacy mode)",
            Some("missing_authorization_header" | "invalid_api_key" | "http_401") => {
                "authentication failed (details withheld in privacy mode)"
            }
            Some("http_403") => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            Some("too_many_search_requests" | "http_429" | "http_503") => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // gridpnt's own messages about a query that names no table or index.
    for own in [
        crate::backend::azuretable::NEEDS_TABLE,
        crate::backend::meilisearch::NEEDS_INDEX,
    ] {
        if raw == own {
            return own;
        }
    }
    // Excel Online errors carry `[ExcelOnline <code>]`: Microsoft Graph's
    // error code (whose case varies) or `http_<status>`. (DB-049)
    if let Some(rest) = raw.strip_prefix("[ExcelOnline ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code.to_ascii_lowercase().as_str() {
            "itemnotfound" | "http_404" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "invalidargument" | "invalidrequest" | "badrequest" | "invalidrange" | "http_400" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "accessdenied" | "forbidden" | "http_403" => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            "invalidauthenticationtoken" | "unauthenticated" | "http_401" => {
                "authentication failed (details withheld in privacy mode)"
            }
            "toomanyrequests" | "activitylimitreached" | "servicenotavailable" | "http_429" | "http_503" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "timeout" | "http_504" => "query timed out and was cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Salesforce errors carry `[Salesforce <errorCode>]`: the code Salesforce
    // sent or `http_<status>`, never the message, which quotes the query and
    // can quote a value. (DB-049)
    if let Some(rest) = raw.strip_prefix("[Salesforce ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "MALFORMED_QUERY" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "INVALID_FIELD" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "INVALID_TYPE" | "NOT_FOUND" | "http_404" | "bad_object" => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            "INVALID_QUERY_FILTER_OPERATOR" | "INVALID_QUERY_LOCATOR" | "MALFORMED_ID" | "http_400" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "INSUFFICIENT_ACCESS"
            | "INSUFFICIENT_ACCESS_OR_READONLY"
            | "API_DISABLED_FOR_ORG"
            | "API_CURRENTLY_DISABLED"
            | "FUNCTIONALITY_NOT_ENABLED"
            | "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "INVALID_SESSION_ID" | "invalid_grant" | "http_401" => {
                "authentication failed (details withheld in privacy mode)"
            }
            "REQUEST_LIMIT_EXCEEDED" | "QUERY_TOO_COMPLICATED" | "http_429" | "http_503" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "QUERY_TIMEOUT" => "query timed out and was cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Realtime Database errors carry `[Firebase <code>]`: a fixed word read
    // from the shape of the server's message, or `http_<status>`. (DB-051)
    if let Some(rest) = raw.strip_prefix("[Firebase ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "permission_denied" | "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "index_not_defined" | "bad_path" | "bad_request" | "http_400" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_404" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "too_big" | "http_429" | "http_503" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // CloudWatch Logs errors carry `[CloudWatch <name>]`: the exception name
    // from `__type`, a query's end state (QueryFailed, QueryTimeout,
    // QueryCancelled) or `http_<status>`. (DB-045)
    if let Some(rest) = raw.strip_prefix("[CloudWatch ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "MalformedQueryException" | "InvalidParameterException" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "ResourceNotFoundException" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "AccessDeniedException" | "http_403" => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            "UnrecognizedClientException"
            | "InvalidSignatureException"
            | "MissingAuthenticationTokenException"
            | "ExpiredTokenException"
            | "IncompleteSignatureException"
            | "http_401" => "authentication failed (details withheld in privacy mode)",
            "LimitExceededException" | "ThrottlingException" | "ServiceQuotaExceededException" | "http_429" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "QueryTimeout" => "query timed out and was cancelled",
            "QueryCancelled" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Splunk errors carry `[Splunk <code>]`: `http_<status>`, the type of
    // the message a failed job left (FATAL, ERROR), or a fixed word of
    // gridpnt's own (`cancelled`, `bad_reply` ...), never the message. (DB-046)
    if let Some(rest) = raw.strip_prefix("[Splunk ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "http_400" | "FATAL" | "ERROR" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_429" | "http_503" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            "http_504" => "query timed out and was cancelled",
            "cancelled" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // gridpnt's own CloudWatch Logs messages hold no database text.
    if raw == crate::backend::cloudwatchlogs::NEEDS_LOG_GROUPS {
        return crate::backend::cloudwatchlogs::NEEDS_LOG_GROUPS;
    }
    if raw == crate::backend::cloudwatchlogs::COST_WARNING {
        return "CloudWatch Logs Insights cost warning: every query is billed by the data it scans; run the query again to go ahead";
    }
    // QuestDB errors carry `[QuestDB <kind>]`: a fixed name read from the
    // shape of the message (QuestDB has no error codes), or `http_<status>`.
    if let Some(rest) = raw.strip_prefix("[QuestDB ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "NOT_FOUND" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "COLUMN" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "INVALID" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "CANCELLED" => "cancelled",
            "TIMEOUT" => "query timed out and was cancelled",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            "http_403" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // InfluxDB errors carry `[InfluxDB <kind>]`: a fixed name read from the
    // shape of the message (InfluxDB has no error codes), or `http_<status>`.
    if let Some(rest) = raw.strip_prefix("[InfluxDB ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "PARSE" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "DATABASE_NOT_FOUND" => "database error: SCHEMA_NOT_FOUND (details withheld in privacy mode)",
            "NOT_FOUND" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "AUTH" => "authentication failed (details withheld in privacy mode)",
            "FORBIDDEN" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "TIMEOUT" => "query timed out and was cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // SurrealDB errors carry `[SurrealDB <kind>]`: the error's own kind
    // (NotFound, Validation, NotAllowed, TimedOut ...), or PARSE and AUTH.
    if let Some(rest) = raw.strip_prefix("[SurrealDB ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "NotFound" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "PARSE" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "Validation" => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "NotAllowed" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "AUTH" => "authentication failed (details withheld in privacy mode)",
            "TimedOut" => "query timed out and was cancelled",
            "Cancelled" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // ArangoDB errors carry `[ArangoDB <errorNum>]`, or `http_401`.
    if let Some(rest) = raw.strip_prefix("[ArangoDB ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "1203" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "1228" => "database error: SCHEMA_NOT_FOUND (details withheld in privacy mode)",
            "1501" | "1502" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            // Unknown variables, functions or bind parameters, and wrong arguments.
            "1510" | "1511" | "1512" | "1540" | "1541" | "1542" | "1550" | "1551" | "1552" | "1553" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "1500" => "cancelled",
            "32" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            "11" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "http_401" => "authentication failed (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Couchbase errors carry `[Couchbase <code>]`: the query service's
    // numeric code (3xxx parse and semantics, 4xxx plans), or `http_<status>`.
    if let Some(rest) = raw.strip_prefix("[Couchbase ")
        && let Some((code, _)) = rest.split_once(']')
    {
        let number = code.parse::<u32>().ok();
        return match (code, number) {
            ("12003", _) => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            ("3000", _) => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            (_, Some(3001..=4999)) => "database error: INVALID_QUERY (details withheld in privacy mode)",
            ("1000" | "13014", _) => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            ("2120" | "10000" | "http_401", _) => "authentication failed (details withheld in privacy mode)",
            ("1080", _) => "query timed out and was cancelled",
            ("1010", _) => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Neptune errors carry `[Neptune <code>]`: the exception name Neptune
    // sends (MalformedQueryException ...), or `http_<status>`.
    if let Some(rest) = raw.strip_prefix("[Neptune ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "MalformedQueryException" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "TimeLimitExceededException" => "query timed out and was cancelled",
            "CancelledByUserException" => "cancelled",
            "AccessDeniedException" | "ReadOnlyViolationException" => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            "MemoryLimitExceededException"
            | "QueryLimitExceededException"
            | "ThrottlingException"
            | "TooManyRequestsException" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "BadRequestException" | "InvalidParameterException" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "http_401" | "http_403" => "authentication failed (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Vector database errors carry `[<store> <code>]`: an HTTP status
    // (Qdrant, Weaviate), Chroma's error name, Milvus's numeric code, or
    // Pinecone's error code (a name, or a gRPC status number).
    if let Some((store, rest)) = [
        "[Qdrant ",
        "[Weaviate ",
        "[Chroma ",
        "[Milvus ",
        "[Zilliz ",
        "[Pinecone ",
    ]
    .iter()
    .find_map(|prefix| raw.strip_prefix(prefix).map(|rest| (*prefix, rest)))
        && let Some((code, _)) = rest.split_once(']')
    {
        let not_found = "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)";
        let invalid = "database error: INVALID_QUERY (details withheld in privacy mode)";
        let login = "authentication failed (details withheld in privacy mode)";
        let denied = "database error: PERMISSION_DENIED (details withheld in privacy mode)";
        let limit = "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)";
        return match (store, code) {
            (_, "http_404" | "NotFoundError" | "NOT_FOUND") => not_found,
            (_, "http_400" | "http_422" | "graphql" | "InvalidArgumentError" | "INVALID_ARGUMENT") => invalid,
            (_, "http_401" | "AuthError" | "AuthenticationError" | "UNAUTHENTICATED") => login,
            (_, "http_403" | "AuthorizationError" | "PERMISSION_DENIED") => denied,
            (_, "http_429" | "RESOURCE_EXHAUSTED") => limit,
            ("[Milvus " | "[Zilliz ", "100") => not_found,
            ("[Milvus " | "[Zilliz ", "1100" | "1801") => invalid,
            ("[Milvus " | "[Zilliz ", "1800") => login,
            // gRPC status numbers.
            ("[Pinecone ", "5") => not_found,
            ("[Pinecone ", "3") => invalid,
            ("[Pinecone ", "16") => login,
            ("[Pinecone ", "7") => denied,
            ("[Pinecone ", "8") => limit,
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // CouchDB errors carry `[CouchDB <error>]`: CouchDB's own error name.
    if let Some(rest) = raw.strip_prefix("[CouchDB ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "not_found" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            // CouchDB's `invalid_*` errors (operator, selector, sort ...) all
            // mean the request was malformed.
            "bad_request" | "no_usable_index" | "query_parse_error" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            code if code.starts_with("invalid_") => "database error: INVALID_QUERY (details withheld in privacy mode)",
            "unauthorized" => "authentication failed (details withheld in privacy mode)",
            "forbidden" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "timeout" => "query timed out and was cancelled",
            "too_many_requests" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    if raw == crate::backend::dynamodb::SCAN_WARNING {
        return "DynamoDB full-table read warning: run the query again to go ahead";
    }
    // Spanner, Firestore and Google Sheets errors carry Google's canonical
    // status name.
    if let Some(rest) = raw
        .strip_prefix("[Spanner ")
        .or_else(|| raw.strip_prefix("[Firestore "))
        .or_else(|| raw.strip_prefix("[Sheets "))
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "INVALID_ARGUMENT" | "FAILED_PRECONDITION" | "OUT_OF_RANGE" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "NOT_FOUND" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "PERMISSION_DENIED" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "UNAUTHENTICATED" => "authentication failed (details withheld in privacy mode)",
            "RESOURCE_EXHAUSTED" => "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)",
            "DEADLINE_EXCEEDED" => "query timed out and was cancelled",
            "CANCELLED" | "ABORTED" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    if raw.starts_with("ALLOW FILTERING makes every ") && raw.ends_with("Run the query again to go ahead.") {
        return "ALLOW FILTERING reads every partition on every node; run the query again to go ahead";
    }
    // Elasticsearch and OpenSearch errors carry a fixed `[Engine <type>]`
    // prefix built from the error's type, never from its message.
    if let Some(rest) = raw
        .strip_prefix("[Elasticsearch ")
        .or_else(|| raw.strip_prefix("[OpenSearch "))
        && let Some((kind, _)) = rest.split_once(']')
    {
        return match kind {
            "index_not_found_exception" | "IndexNotFoundException" => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            "parsing_exception" | "ParserException" | "SyntaxCheckException" | "SqlParseException" => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            "verification_exception" | "SemanticCheckException" => {
                "database error: INVALID_QUERY (details withheld in privacy mode)"
            }
            "NumberFormatException" | "ExpressionEvaluationException" => {
                "database error: CAST_INVALID_INPUT (details withheld in privacy mode)"
            }
            "security_exception" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "authentication_failed" => "authentication failed (details withheld in privacy mode)",
            "circuit_breaking_exception" | "es_rejected_execution_exception" | "http_429" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            "task_cancelled_exception" => "cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Trino / Presto errors carry a fixed `[Trino <errorName>]` prefix.
    if let Some(rest) = raw.strip_prefix("[Trino ")
        && let Some((name, _)) = rest.split_once(']')
    {
        return match name {
            "TABLE_NOT_FOUND" | "SCHEMA_NOT_FOUND" | "CATALOG_NOT_FOUND" => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            "COLUMN_NOT_FOUND" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "SYNTAX_ERROR" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "INVALID_CAST_ARGUMENT" | "INVALID_FUNCTION_ARGUMENT" | "TYPE_MISMATCH" => {
                "database error: CAST_INVALID_INPUT (details withheld in privacy mode)"
            }
            "DIVISION_BY_ZERO" => "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)",
            "FUNCTION_NOT_FOUND" => "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)",
            "AMBIGUOUS_NAME" => "database error: AMBIGUOUS_REFERENCE (details withheld in privacy mode)",
            "PERMISSION_DENIED" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "USER_CANCELED" => "cancelled",
            "EXCEEDED_TIME_LIMIT" => "query timed out and was cancelled",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Amazon Athena errors carry a fixed `[Athena <code>]` prefix.
    if let Some(rest) = raw.strip_prefix("[Athena ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "TABLE_NOT_FOUND" | "ResourceNotFoundException" | "MetadataException" => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            "COLUMN_NOT_FOUND" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "SYNTAX_ERROR" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "INVALID_CAST_ARGUMENT" => "database error: CAST_INVALID_INPUT (details withheld in privacy mode)",
            "DIVISION_BY_ZERO" => "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)",
            "PERMISSION_DENIED" | "AccessDeniedException" => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            "UnrecognizedClientException" | "InvalidSignatureException" | "ExpiredTokenException" => {
                "authentication failed (details withheld in privacy mode)"
            }
            "BYTES_SCANNED_LIMIT" | "TooManyRequestsException" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // libSQL / Turso Hrana errors carry a fixed `[libSQL <code>]` prefix.
    if let Some(rest) = raw.strip_prefix("[libSQL ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "SQLITE_ERROR_NO_TABLE" => "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)",
            "SQLITE_ERROR_NO_COLUMN" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "SQLITE_ERROR_SYNTAX" | "SQL_PARSE_ERROR" => {
                "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)"
            }
            "SQLITE_ERROR_NO_FUNCTION" => "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)",
            "SQLITE_READONLY" | "SQLITE_AUTH" => "database error: PERMISSION_DENIED (details withheld in privacy mode)",
            "UNAUTHORIZED" => "authentication failed (details withheld in privacy mode)",
            _ => "database error (details withheld in privacy mode)",
        };
    }
    // Amazon Redshift Data API errors carry a fixed `[Redshift <code>]` prefix.
    if let Some(rest) = raw.strip_prefix("[Redshift ")
        && let Some((code, _)) = rest.split_once(']')
    {
        return match code {
            "RELATION_NOT_FOUND" | "ResourceNotFoundException" => {
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)"
            }
            "COLUMN_NOT_FOUND" => "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)",
            "SYNTAX_ERROR" => "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)",
            "CAST_INVALID_INPUT" => "database error: CAST_INVALID_INPUT (details withheld in privacy mode)",
            "DIVISION_BY_ZERO" => "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)",
            "FUNCTION_NOT_FOUND" => "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)",
            "PERMISSION_DENIED" | "AccessDeniedException" => {
                "database error: PERMISSION_DENIED (details withheld in privacy mode)"
            }
            "UnrecognizedClientException" | "InvalidSignatureException" | "ExpiredTokenException" => {
                "authentication failed (details withheld in privacy mode)"
            }
            "ActiveStatementsExceededException" | "ThrottlingException" => {
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld in privacy mode)"
            }
            _ => "database error (details withheld in privacy mode)",
        };
    }
    if raw.contains("is stopped. Running a query will start it")
        || raw.contains("is suspended. Running a query will start it")
    {
        return "warehouse is stopped; running a query will start it (costs money). Run again to go ahead.";
    }
    if raw.contains("TABLE_OR_VIEW_NOT_FOUND")
        || raw.starts_with("no such table:")
        || raw.contains("[42P01]")
        || raw.contains("[MSSQL 208]")
        || raw.contains("[MySQL 1146]")
    {
        return "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld in privacy mode)";
    }
    if raw.contains("UNRESOLVED_COLUMN")
        || raw.starts_with("no such column:")
        || raw.contains("[42703]")
        || raw.contains("[MSSQL 207]")
        || raw.contains("[MySQL 1054]")
    {
        return "database error: UNRESOLVED_COLUMN (details withheld in privacy mode)";
    }
    if raw.contains("PARSE_SYNTAX_ERROR")
        || raw.contains("syntax error")
        || raw.contains("[42601]")
        || raw.contains("[MSSQL 102]")
        || raw.contains("[MSSQL 156]")
        || raw.contains("[MySQL 1064]")
    {
        return "database error: PARSE_SYNTAX_ERROR (details withheld in privacy mode)";
    }
    if raw.contains("CAST_INVALID_INPUT")
        || raw.contains("INVALID_PARAMETER_VALUE")
        || raw.contains("[22P02]")
        || raw.contains("[MSSQL 241]")
        || raw.contains("[MSSQL 245]")
        || raw.contains("[MSSQL 8114]")
        || raw.contains("[MySQL 1264]")
        || raw.contains("[MySQL 1292]")
        || raw.contains("[MySQL 1366]")
        || raw.contains("[MySQL 1411]")
        || raw.contains("[MySQL 1690]")
    {
        return "database error: CAST_INVALID_INPUT (details withheld in privacy mode)";
    }
    if raw.contains("DATATYPE_MISMATCH")
        || raw.contains("[42804]")
        || raw.contains("[MSSQL 206]")
        || raw.contains("[MSSQL 8117]")
    {
        return "database error: DATATYPE_MISMATCH (details withheld in privacy mode)";
    }
    if raw.contains("DIVIDE_BY_ZERO")
        || raw.contains("[22012]")
        || raw.contains("[MSSQL 8134]")
        || raw.contains("[MySQL 1365]")
    {
        return "database error: DIVIDE_BY_ZERO (details withheld in privacy mode)";
    }
    if raw.contains("AMBIGUOUS_REFERENCE")
        || raw.contains("[42702]")
        || raw.contains("[MSSQL 209]")
        || raw.contains("[MySQL 1052]")
    {
        return "database error: AMBIGUOUS_REFERENCE (details withheld in privacy mode)";
    }
    if raw.contains("UNRESOLVED_ROUTINE")
        || raw.starts_with("no such function:")
        || raw.contains("[42883]")
        || raw.contains("[MSSQL 195]")
        || raw.contains("[MSSQL 2812]")
        || raw.contains("[MySQL 1128]")
        || raw.contains("[MySQL 1305]")
    {
        return "database error: UNRESOLVED_ROUTINE (details withheld in privacy mode)";
    }
    if raw.contains("PERMISSION_DENIED")
        || raw.contains("(HTTP 403)")
        || raw.contains("[42501]")
        || raw.contains("[MSSQL 229]")
        || raw.contains("[MSSQL 230]")
        || raw.contains("[MSSQL 297]")
        || raw.contains("[MSSQL 916]")
        || raw.contains("[MySQL 1044]")
        || raw.contains("[MySQL 1142]")
        || raw.contains("[MySQL 1143]")
        || raw.contains("[MySQL 1227]")
        || raw.contains("[MySQL 1290]")
        || raw.contains("[MySQL 1370]")
        || raw.contains("[MySQL 1792]")
    {
        return "database error: PERMISSION_DENIED (details withheld in privacy mode)";
    }
    if raw.contains("(HTTP 401)")
        || raw.contains("[28P01]")
        || raw.contains("[28000]")
        || raw.contains("[MSSQL 18456]")
        || raw.contains("[MySQL 1045]")
        || raw.contains("[MySQL 1698]")
        || raw.contains("[MySQL 2059]")
    {
        return "authentication failed (details withheld in privacy mode)";
    }
    "database error (details withheld in privacy mode)"
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogItem {
    pub name: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub has_children: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogPage {
    pub path: Vec<String>,
    pub total: usize,
    pub items: Vec<CatalogItem>,
    /// Pass back as `cursor` for the next page; `null` on the last one.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub path: Vec<String>,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchPage {
    pub pattern: String,
    pub matches: Vec<SearchHit>,
    /// Pass back as `cursor` for the next page; `null` on the last one.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColumnDescription {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TableDescription {
    pub path: Vec<String>,
    pub columns: Vec<ColumnDescription>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColumnSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: String,
}

/// Returned by `run_query` when privacy mode is on. Carries no `Value` fields.
#[derive(Debug, Clone, Serialize)]
pub struct ShapeOnlyResult {
    pub privacy_mode: bool,
    pub columns: Vec<ColumnSpec>,
    pub row_count: usize,
    pub truncated: bool,
    pub elapsed_ms: u128,
}

/// Returned by `run_query` only when the human explicitly disabled privacy mode.
#[derive(Debug, Clone, Serialize)]
pub struct BoundedRows {
    pub privacy_mode: bool,
    pub columns: Vec<ColumnSpec>,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub row_count: usize,
    pub returned_rows: usize,
    pub truncated: bool,
    pub elapsed_ms: u128,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum QueryView {
    ShapeOnly(ShapeOnlyResult),
    Rows(BoundedRows),
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalReceipt {
    pub id: String,
    pub connection: String,
    pub status: &'static str,
    pub classification: &'static str,
    pub missing_where: bool,
}

pub struct AgentSession {
    backend: Box<dyn Backend>,
    connection: String,
    env: Option<String>,
    policy: AgentPolicy,
    cache: CatalogCache,
    audit: AuditLog,
    review: ReviewStore,
    /// Whether the database is reached over a network, so MCP clients can
    /// be told which tools are open-world (convention §7.4).
    network: bool,
}

impl AgentSession {
    pub fn new(
        backend: Box<dyn Backend>,
        connection: String,
        env: Option<String>,
        policy: AgentPolicy,
        audit: AuditLog,
    ) -> Self {
        let cache = backend
            .cache_name()
            .map(|name| CatalogCache::for_connection(&name))
            .unwrap_or_default();
        let mut session = Self::with_cache(backend, connection, env, policy, cache, audit);
        session.review = ReviewStore::default_location();
        session
    }

    pub fn with_cache(
        backend: Box<dyn Backend>,
        connection: String,
        env: Option<String>,
        policy: AgentPolicy,
        cache: CatalogCache,
        audit: AuditLog,
    ) -> Self {
        AgentSession {
            backend,
            connection,
            env,
            policy,
            cache,
            audit,
            review: ReviewStore::disabled(),
            network: false,
        }
    }

    pub fn with_review(mut self, review: ReviewStore) -> Self {
        self.review = review;
        self
    }

    /// Mark the database as reached over a network.
    pub fn with_network(mut self, network: bool) -> Self {
        self.network = network;
        self
    }

    pub fn reaches_network(&self) -> bool {
        self.network
    }

    pub fn connection(&self) -> &str {
        &self.connection
    }

    pub fn env(&self) -> Option<&str> {
        self.env.as_deref()
    }

    pub fn policy(&self) -> AgentPolicy {
        self.policy
    }

    pub fn list_catalog(
        &mut self,
        path: &[String],
        refresh: bool,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<CatalogPage, SafeError> {
        let limit = checked_limit(limit, DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT)?;
        let nodes = self.load_children(path, refresh)?;
        let nodes = self.agent_view(path, nodes);
        let total = nodes.len();
        // The cursor belongs to this listing as it is now: its path and
        // every name in it.
        let listing = Fingerprint::of("list_catalog", path.iter().chain(nodes.iter().map(|node| &node.name)));
        let start = listing.start(cursor, total)?;
        let end = total.min(start.saturating_add(limit));
        let items: Vec<CatalogItem> = nodes[start..end]
            .iter()
            .map(|node| catalog_item(node, self.policy.comments))
            .collect();
        Ok(CatalogPage {
            path: path.to_vec(),
            total,
            items,
            next_cursor: (end < total).then(|| listing.cursor(end)),
        })
    }

    /// Search cached catalog listings (and load `scope`, or the root when the
    /// cache is still empty) using smartcase substring matching. Never crawls
    /// unopened scopes (PERF-005).
    pub fn search_catalog(
        &mut self,
        pattern: &str,
        scope: Option<&[String]>,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<SearchPage, SafeError> {
        if pattern.is_empty() {
            return Err(SafeError::own("pattern must not be empty"));
        }
        let limit = checked_limit(limit, DEFAULT_SEARCH_LIMIT, MAX_SEARCH_LIMIT)?;

        // Ensure the requested scope (or root if nothing is cached yet) is loaded.
        if let Some(prefix) = scope {
            let _ = self.load_children(prefix, false)?;
        } else if self.cache.is_empty() {
            let _ = self.load_children(&[], false)?;
        }

        // Every match is found, so a page is cut from the whole list and a
        // cursor can tell when that list has changed since it was given.
        let mut matches = Vec::new();
        let allow_comments = self.policy.comments;

        for (parent, nodes) in self.cache.entries() {
            if let Some(prefix) = scope
                && !parent.starts_with(prefix)
            {
                continue;
            }
            // Names taken from stored values are searched as the agent sees
            // them, by position, so a search cannot test for a value.
            let nodes = self.agent_view(&parent, nodes.to_vec());
            for node in &nodes {
                if !smartcase_contains(&node.name, pattern) {
                    continue;
                }
                let mut full_path = parent.clone();
                full_path.push(node.name.clone());
                matches.push(SearchHit {
                    path: full_path,
                    kind: node_kind_name(node.kind),
                    detail: visible_detail(node, allow_comments),
                });
            }
        }

        let total = matches.len();
        let found = Fingerprint::of(
            "search_catalog",
            [pattern.to_string()]
                .iter()
                .chain(scope.unwrap_or_default())
                .chain(matches.iter().flat_map(|hit| hit.path.iter())),
        );
        let start = found.start(cursor, total)?;
        let end = total.min(start.saturating_add(limit));
        let page: Vec<SearchHit> = matches.drain(start..end).collect();
        Ok(SearchPage {
            pattern: pattern.to_string(),
            matches: page,
            next_cursor: (end < total).then(|| found.cursor(end)),
        })
    }

    pub fn describe_table(&mut self, path: &[String], refresh: bool) -> Result<TableDescription, SafeError> {
        if self.backend.relation_sql(path).is_none() {
            return Err(SafeError::own("path does not name a table or view for this backend"));
        }
        let nodes = self.load_children(path, refresh)?;
        let columns = self
            .agent_view(path, nodes)
            .into_iter()
            .filter(|n| n.kind == NodeKind::Column)
            .map(|n| ColumnDescription {
                name: n.name,
                data_type: n.detail,
            })
            .collect();
        Ok(TableDescription {
            path: path.to_vec(),
            columns,
        })
    }

    pub fn run_query(&mut self, sql: &str) -> Result<QueryView, SafeError> {
        let verdict = guard::classify_in(self.backend.query_language(), sql);
        if !self.policy.queries {
            let error =
                SafeError::own("refused: free-form queries are disabled on this connection (agent_queries = off)");
            self.record_audit("run_query", sql, verdict.kind, None, false, 0, "refused", Some(&error));
            return Err(error);
        }
        if !verdict.allowed_read_only() {
            let error = SafeError::own(format!("refused (read-only): {}", verdict.reason));
            self.record_audit("run_query", sql, verdict.kind, None, false, 0, "refused", Some(&error));
            return Err(error);
        }
        // Redis, MongoDB, the document stores, the log stores and the JSON
        // queries of etcd, Azure Table and Meilisearch name their own
        // columns, so a word such as PIVOT there is data, not a SQL
        // pivot; their own ways of naming columns after values (a document
        // store's computed names, a log parser that takes names from the
        // lines) are found by `column_names_from_values`. KQL names columns
        // after values with its pivot and bag_unpack plugins, and splits text
        // unlike SQL, so it has a check of its own. An A1 range has no way to
        // name a column at all (a header row is stored values, found by
        // `column_names_from_values`), SOQL names columns only after fields
        // and aliases, and a Realtime Database read takes its names from the
        // stored keys, found the same way.
        let language = self.backend.query_language();
        let mql = language == guard::QueryLanguage::Mql;
        let derived_names = match language {
            guard::QueryLanguage::Mql
            | guard::QueryLanguage::Redis
            | guard::QueryLanguage::SurrealQl
            | guard::QueryLanguage::Aql
            | guard::QueryLanguage::Mango
            | guard::QueryLanguage::LogQl
            | guard::QueryLanguage::LogsQl
            | guard::QueryLanguage::LogsInsights
            | guard::QueryLanguage::Spl
            | guard::QueryLanguage::A1
            | guard::QueryLanguage::Soql
            | guard::QueryLanguage::Rtdb
            | guard::QueryLanguage::Etcd
            | guard::QueryLanguage::AzureTable
            | guard::QueryLanguage::Meilisearch => None,
            guard::QueryLanguage::Solr if guard::solr::is_json(sql) => None,
            guard::QueryLanguage::Sparql => None,
            guard::QueryLanguage::Kql => guard::kql::names_columns_from_data(sql)
                .then_some("refused (privacy mode): pivot and bag_unpack name columns after cell values"),
            _ => {
                contains_pivot(sql).then_some("refused (privacy mode): PIVOT can derive column names from cell values")
            }
        };
        if self.policy.privacy
            && let Some(reason) = derived_names
        {
            let error = SafeError::own(reason);
            self.record_audit("run_query", sql, verdict.kind, None, false, 0, "refused", Some(&error));
            return Err(error);
        }

        let started = Instant::now();
        let outcome = exec::run(self.backend.as_mut(), sql);
        let elapsed = started.elapsed().as_millis();

        match outcome {
            Ok(mut result) => {
                let computed = (mql && guard::mql::has_computed_headers(sql))
                    || self.backend.column_names_from_values(sql, &result.columns);
                if self.policy.privacy && computed {
                    // Names the backend gives itself (a key column) say
                    // nothing about the data and stay.
                    let own = self.backend.own_column_names();
                    for (index, name) in result.columns.iter_mut().enumerate() {
                        if !own.contains(&name.as_str()) {
                            *name = format!("column_{}", index + 1);
                        }
                    }
                }
                let row_count = result.rows.len();
                let truncated = result.truncated;
                self.record_audit(
                    "run_query",
                    sql,
                    verdict.kind,
                    Some(row_count),
                    truncated,
                    elapsed,
                    "ok",
                    None,
                );
                Ok(self.format_query_result(result, elapsed))
            }
            Err(raw) => {
                let error = SafeError::from_backend(&raw, self.policy.privacy);
                self.record_audit(
                    "run_query",
                    sql,
                    verdict.kind,
                    None,
                    false,
                    elapsed,
                    "error",
                    Some(&error),
                );
                Err(error)
            }
        }
    }

    /// Queue one SQL statement (read, write, or DDL) for the human to review,
    /// edit, run (with typed confirmation for writes/DDL), or reject in the
    /// TUI. Never executes SQL against the database. (AGENT-002, AGENT-007)
    pub fn propose_statement(&mut self, sql: &str, reason: Option<&str>) -> Result<ProposalReceipt, SafeError> {
        let trimmed = sql.trim();
        let verdict = guard::classify_in(self.backend.query_language(), trimmed);
        if !verdict.allowed_read_only() && !verdict.is_confirmed_write() {
            let error = SafeError::own(format!("refused proposal: {}", verdict.reason));
            self.record_audit(
                "propose_statement",
                trimmed,
                verdict.kind,
                None,
                false,
                0,
                "refused",
                Some(&error),
            );
            return Err(error);
        }
        let kind_str = audit::kind_name(verdict.kind);
        let proposal = self
            .review
            .propose(
                &self.connection,
                trimmed,
                kind_str,
                verdict.missing_where,
                reason.map(str::to_string),
            )
            .map_err(|e| SafeError::own(format!("could not save proposal: {e}")))?;
        self.record_audit(
            "propose_statement",
            trimmed,
            verdict.kind,
            None,
            false,
            0,
            "proposed",
            None,
        );
        Ok(ProposalReceipt {
            id: proposal.id,
            connection: self.connection.clone(),
            status: "queued_for_human_review",
            classification: kind_str,
            missing_where: verdict.missing_where,
        })
    }

    /// Profiling is written as SQL aggregates. Refuse before writing any for a
    /// database that cannot run them exactly. (D-032)
    fn require_sql_profiling(&self) -> Result<(), SafeError> {
        if self.backend.supports_sql_profiling() {
            Ok(())
        } else {
            Err(SafeError::own(
                "profiling is not available for this database (it cannot run exact SQL aggregates)",
            ))
        }
    }

    pub fn profile_table(&mut self, path: &[String], columns: Option<&[String]>) -> Result<TableProfile, SafeError> {
        self.require_sql_profiling()?;
        let relation = self
            .backend
            .relation_sql(path)
            .ok_or_else(|| SafeError::own("path does not name a table or view for this backend"))?;
        let catalog_columns = self.load_children(path, false)?;
        let quoted = prequote_columns(self.backend.as_ref(), &catalog_columns);
        let comparable_map: std::collections::HashMap<String, bool> = catalog_columns
            .iter()
            .filter(|n| n.kind == NodeKind::Column)
            .map(|c| (c.detail.clone(), self.backend.is_comparable_type(&c.detail)))
            .collect();
        let quote = |name: &str| {
            quoted
                .get(name)
                .cloned()
                .unwrap_or_else(|| format!("\"{}\"", name.replace('"', "\"\"")))
        };
        let is_comparable = |detail: &str| {
            comparable_map
                .get(detail)
                .copied()
                .unwrap_or_else(|| profile::is_comparable_type(detail))
        };
        let mut run = |sql: &str| self.execute_internal("profile_table", sql);
        profile::profile_table(
            path,
            &relation,
            &catalog_columns,
            columns,
            &quote,
            &is_comparable,
            &mut run,
            SafeError::own,
        )
    }

    pub fn check_candidate_key(&mut self, path: &[String], columns: &[String]) -> Result<KeyCheck, SafeError> {
        self.require_sql_profiling()?;
        let relation = self
            .backend
            .relation_sql(path)
            .ok_or_else(|| SafeError::own("path does not name a table or view for this backend"))?;
        let catalog_columns = self.load_children(path, false)?;
        let quoted = prequote_columns(self.backend.as_ref(), &catalog_columns);
        let comparable_map: std::collections::HashMap<String, bool> = catalog_columns
            .iter()
            .filter(|n| n.kind == NodeKind::Column)
            .map(|c| (c.detail.clone(), self.backend.is_comparable_type(&c.detail)))
            .collect();
        let quote = |name: &str| {
            quoted
                .get(name)
                .cloned()
                .unwrap_or_else(|| format!("\"{}\"", name.replace('"', "\"\"")))
        };
        let is_comparable = |detail: &str| {
            comparable_map
                .get(detail)
                .copied()
                .unwrap_or_else(|| profile::is_comparable_type(detail))
        };
        let mut run = |sql: &str| self.execute_internal("check_candidate_key", sql);
        profile::check_candidate_key(
            path,
            &relation,
            &catalog_columns,
            columns,
            &quote,
            &is_comparable,
            &mut run,
            SafeError::own,
        )
    }

    pub fn check_duplicates(&mut self, path: &[String], columns: &[String]) -> Result<DuplicateCheck, SafeError> {
        self.require_sql_profiling()?;
        let relation = self
            .backend
            .relation_sql(path)
            .ok_or_else(|| SafeError::own("path does not name a table or view for this backend"))?;
        let catalog_columns = self.load_children(path, false)?;
        let quoted = prequote_columns(self.backend.as_ref(), &catalog_columns);
        let comparable_map: std::collections::HashMap<String, bool> = catalog_columns
            .iter()
            .filter(|n| n.kind == NodeKind::Column)
            .map(|c| (c.detail.clone(), self.backend.is_comparable_type(&c.detail)))
            .collect();
        let quote = |name: &str| {
            quoted
                .get(name)
                .cloned()
                .unwrap_or_else(|| format!("\"{}\"", name.replace('"', "\"\"")))
        };
        let is_comparable = |detail: &str| {
            comparable_map
                .get(detail)
                .copied()
                .unwrap_or_else(|| profile::is_comparable_type(detail))
        };
        let mut run = |sql: &str| self.execute_internal("check_duplicates", sql);
        profile::check_duplicates(
            path,
            &relation,
            &catalog_columns,
            columns,
            &quote,
            &is_comparable,
            &mut run,
            SafeError::own,
        )
    }

    /// Run a profiling SQL statement generated by `profile.rs`, applying the
    /// guard, privacy error scrubbing, and audit logging.
    fn execute_internal(&mut self, tool: &'static str, sql: &str) -> Result<ResultSet, SafeError> {
        let verdict = guard::classify_in(self.backend.query_language(), sql);
        if !verdict.allowed_read_only() {
            let error = SafeError::own(format!("refused (read-only): {}", verdict.reason));
            self.record_audit(tool, sql, verdict.kind, None, false, 0, "refused", Some(&error));
            return Err(error);
        }
        let started = Instant::now();
        let outcome = exec::run(self.backend.as_mut(), sql);
        let elapsed = started.elapsed().as_millis();
        match outcome {
            Ok(result) => {
                self.record_audit(
                    tool,
                    sql,
                    verdict.kind,
                    Some(result.rows.len()),
                    result.truncated,
                    elapsed,
                    "ok",
                    None,
                );
                Ok(result)
            }
            Err(raw) => {
                let error = SafeError::from_backend(&raw, self.policy.privacy);
                self.record_audit(tool, sql, verdict.kind, None, false, elapsed, "error", Some(&error));
                Err(error)
            }
        }
    }

    fn load_children(&mut self, path: &[String], refresh: bool) -> Result<Vec<CatalogNode>, SafeError> {
        worker::children(self.backend.as_mut(), Some(&mut self.cache), path, refresh)
            .map_err(|raw| SafeError::from_backend(&raw, self.policy.privacy))
    }

    /// The catalog entries under `path` as an agent may see them. In privacy
    /// mode, columns a backend named after stored values (a spreadsheet's
    /// header row, a Realtime Database's keys) are listed by position, as a
    /// query's columns are; names the backend gives itself stay. (D-024)
    fn agent_view(&self, path: &[String], mut nodes: Vec<CatalogNode>) -> Vec<CatalogNode> {
        if self.policy.privacy && self.backend.catalog_names_from_values(path) {
            let own = self.backend.own_column_names();
            let columns = nodes.iter_mut().filter(|n| n.kind == NodeKind::Column);
            for (index, node) in columns.enumerate() {
                if !own.contains(&node.name.as_str()) {
                    node.name = format!("column_{}", index + 1);
                }
            }
        }
        nodes
    }

    fn format_query_result(&self, result: ResultSet, elapsed_ms: u128) -> QueryView {
        let columns: Vec<ColumnSpec> = result
            .columns
            .iter()
            .enumerate()
            .map(|(i, name)| ColumnSpec {
                name: name.clone(),
                data_type: result.column_types.get(i).cloned().unwrap_or_default(),
            })
            .collect();
        let row_count = result.rows.len();

        if self.policy.privacy {
            return QueryView::ShapeOnly(ShapeOnlyResult {
                privacy_mode: true,
                columns,
                row_count,
                truncated: result.truncated,
                elapsed_ms,
            });
        }

        let truncated = result.truncated || row_count > MCP_ROW_CAP;
        let rows: Vec<Vec<serde_json::Value>> = result
            .rows
            .into_iter()
            .take(MCP_ROW_CAP)
            .map(|row| row.into_iter().map(value_to_json).collect())
            .collect();
        let returned_rows = rows.len();
        QueryView::Rows(BoundedRows {
            privacy_mode: false,
            columns,
            rows,
            row_count,
            returned_rows,
            truncated,
            elapsed_ms,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn record_audit(
        &self,
        tool: &'static str,
        statement: &str,
        kind: guard::Kind,
        row_count: Option<usize>,
        truncated: bool,
        elapsed_ms: u128,
        outcome: &'static str,
        error: Option<&SafeError>,
    ) {
        let entry = AuditEntry {
            time: audit::now_utc(),
            connection: self.connection.clone(),
            tool,
            statement: statement.to_string(),
            classification: audit::kind_name(kind),
            row_count,
            truncated,
            elapsed_ms,
            outcome,
            error: error.map(|e| e.as_str().to_string()),
        };
        if let Err(err) = self.audit.append(&entry) {
            eprintln!("gridpnt: could not write audit log: {err}");
        }
    }
}

/// Pre-quote every column name using the backend's own quoting rule, before
/// borrowing the backend mutably to execute queries.
/// A page size the caller asked for, or `default`. One out of range is
/// refused rather than quietly changed, so the caller knows what it got
/// (convention §7.5).
fn checked_limit(limit: Option<usize>, default: usize, max: usize) -> Result<usize, SafeError> {
    match limit {
        None => Ok(default),
        Some(limit) if (1..=max).contains(&limit) => Ok(limit),
        Some(limit) => Err(SafeError::own(format!(
            "argument `limit` is {limit}; it must be from 1 to {max}"
        ))),
    }
}

/// A short digest of what a paged answer was cut from: the tool, its
/// arguments and every entry in the full list. A cursor carries it, so a
/// cursor from another query, or from a list that has changed since, is
/// refused rather than answered with the wrong page (convention §7.9).
struct Fingerprint(String);

impl Fingerprint {
    fn of<'a>(tool: &str, parts: impl Iterator<Item = &'a String>) -> Self {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(tool.as_bytes());
        for part in parts {
            // A separator that cannot appear in a name keeps `ab`,`c`
            // apart from `a`,`bc`.
            hash.update([0]);
            hash.update(part.as_bytes());
        }
        let digest = hash.finalize();
        Fingerprint(digest[..8].iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// The cursor for a page that starts at `start`.
    fn cursor(&self, start: usize) -> String {
        format!("{start}.{}", self.0)
    }

    /// Where the page a cursor asks for starts: 0 without one.
    fn start(&self, cursor: Option<&str>, total: usize) -> Result<usize, SafeError> {
        let Some(cursor) = cursor else { return Ok(0) };
        let start = cursor
            .split_once('.')
            .filter(|(_, digest)| *digest == self.0)
            .and_then(|(start, _)| start.parse::<usize>().ok())
            .filter(|start| *start > 0 && *start < total);
        start.ok_or_else(|| {
            SafeError::own(
                "argument `cursor` does not belong to this query as it is now; \
                 ask again without a cursor to start from the first page",
            )
        })
    }
}

fn prequote_columns(backend: &dyn Backend, nodes: &[CatalogNode]) -> BTreeMap<String, String> {
    nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Column)
        .map(|n| (n.name.clone(), backend.quote_ident(&n.name)))
        .collect()
}

fn catalog_item(node: &CatalogNode, allow_comments: bool) -> CatalogItem {
    CatalogItem {
        name: node.name.clone(),
        kind: node_kind_name(node.kind),
        detail: visible_detail(node, allow_comments),
        has_children: node.has_children,
    }
}

fn visible_detail(node: &CatalogNode, allow_comments: bool) -> Option<String> {
    if node.detail.is_empty() {
        return None;
    }
    // Column detail holds type and nullability, not a free-text comment.
    if node.kind == NodeKind::Column || allow_comments {
        Some(node.detail.clone())
    } else {
        None
    }
}

fn node_kind_name(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Catalog => "catalog",
        NodeKind::Schema => "schema",
        NodeKind::Table => "table",
        NodeKind::View => "view",
        NodeKind::Column => "column",
    }
}

fn smartcase_contains(text: &str, pattern: &str) -> bool {
    if pattern.chars().any(char::is_uppercase) {
        text.contains(pattern)
    } else {
        text.to_lowercase().contains(pattern)
    }
}

fn value_to_json(value: Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Integer(n) => serde_json::json!(n),
        Value::Real(x) if x.is_finite() => serde_json::json!(x),
        Value::Real(x) if x.is_infinite() => {
            serde_json::Value::String(if x < 0.0 { "-Infinity" } else { "Infinity" }.into())
        }
        Value::Real(_) => serde_json::Value::String("NaN".into()),
        Value::Decimal(s) => serde_json::Value::String(s),
        Value::Text(s) => {
            if s.chars().count() <= MAX_CELL_CHARS {
                serde_json::Value::String(s)
            } else {
                let mut cut: String = s.chars().take(MAX_CELL_CHARS).collect();
                cut.push('…');
                serde_json::Value::String(cut)
            }
        }
        Value::Blob(bytes) => serde_json::Value::String(format!("<blob {bytes} bytes>")),
    }
}

/// Whether `sql` contains the bare SQL keyword `PIVOT` outside quotes and
/// comments. Called only after `guard::classify` has already confirmed quotes
/// and comments are standard and unambiguous.
pub fn contains_pivot(sql: &str) -> bool {
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '-' && next == Some('-') {
            while i < chars.len() && !matches!(chars[i], '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}') {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c == '\'' || c == '"' || c == '`' {
            let quote = c;
            i += 1;
            while i < chars.len() {
                if chars[i] == quote {
                    if chars.get(i + 1) == Some(&quote) {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if c == '[' {
            while i < chars.len() && chars[i] != ']' {
                i += 1;
            }
            i += 1;
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word.eq_ignore_ascii_case("PIVOT") {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pivot_keyword_is_detected_outside_strings_and_comments() {
        assert!(contains_pivot("SELECT * FROM t PIVOT (COUNT(*) FOR c IN ('a'))"));
        assert!(contains_pivot("SELECT * FROM (pivot t on c)"));
        assert!(contains_pivot("SELECT * FROM t -- hi\rPIVOT (COUNT(*) FOR c IN ('a'))"));
        assert!(contains_pivot(
            "SELECT * FROM t -- hi\u{2028}PIVOT (COUNT(*) FOR c IN ('a'))"
        ));
        assert!(!contains_pivot("SELECT 'PIVOT' FROM t"));
        assert!(!contains_pivot("SELECT \"pivot\" FROM t"));
        assert!(!contains_pivot("SELECT pivot_table FROM t -- PIVOT"));
        assert!(!contains_pivot("SELECT 1 /* PIVOT */"));
    }

    #[test]
    fn backend_errors_never_leak_raw_text_in_privacy_mode() {
        let canary = "alice.secret.ssn.123-45-6789@corp.example";
        for raw in [
            format!("CAST_INVALID_INPUT: The value '{canary}' cannot be cast to INT"),
            format!("DATATYPE_MISMATCH: cannot compare {canary}"),
            format!("DIVIDE_BY_ZERO: row {canary}"),
            format!("no such function: {canary}"),
            format!("TABLE_OR_VIEW_NOT_FOUND: {canary}"),
            format!("no such column: {canary}"),
            format!("Databricks said no (HTTP 403): {canary}"),
            format!("[MSSQL 245] Conversion failed when converting the nvarchar value '{canary}' to data type int."),
            format!("[MSSQL 229] The SELECT permission was denied on the object '{canary}'."),
            format!("unexpected failure involving {canary}"),
        ] {
            let scrubbed = SafeError::from_backend(&raw, true);
            assert!(
                !scrubbed.as_str().contains(canary),
                "leaked canary from `{raw}` -> `{scrubbed}`"
            );
        }
        assert!(
            SafeError::from_backend("CAST_INVALID_INPUT: The value 'ALGERIA' cannot be cast", true)
                .as_str()
                .contains("CAST_INVALID_INPUT")
        );
        assert!(
            SafeError::from_backend("[MSSQL 245] Conversion failed for 'SECRET'", true)
                .as_str()
                .contains("CAST_INVALID_INPUT")
        );
    }
}
