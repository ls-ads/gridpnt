//! TCLIService, HiveServer2's RPC interface, over one transport: a session,
//! statements run asynchronously with a server-side timeout, status polls,
//! result fetches, cancel and close, and the metadata operations the
//! catalog uses. Requests and replies are built and read field by field
//! after Hive's `TCLIService.thrift`.

use std::time::Duration;

use super::thrift::{self, CALL, EXCEPTION, STRING, Struct, Value};
use super::transport::{Endpoint, Transport};
use crate::backend::Result;

/// The newest protocol gridpnt asks for (HIVE_CLI_SERVICE_PROTOCOL_V10).
pub const PROTOCOL_V10: i32 = 9;

/// TOperationState values.
pub const FINISHED: i32 = 2;
pub const CANCELED: i32 = 3;
pub const CLOSED: i32 = 4;
pub const ERROR: i32 = 5;
pub const TIMEDOUT: i32 = 8;

pub struct Client {
    transport: Transport,
    engine: &'static str,
    seq: i32,
    /// The TSessionHandle, sent back with every request.
    session: Struct,
    pub protocol: i32,
}

impl Client {
    /// Connect, log in, and open a session in `database`.
    pub fn open(endpoint: &Endpoint, database: Option<&str>, timeout: Duration) -> Result<Self> {
        let transport = Transport::open(endpoint, timeout)?;
        let mut client = Client {
            transport,
            engine: endpoint.engine,
            seq: 0,
            session: Struct::new(),
            protocol: 0,
        };
        let mut configuration = Vec::new();
        if let Some(database) = database {
            configuration.push((Value::string("use:database"), Value::string(database)));
        }
        let request = Struct::new()
            .with(1, Value::I32(PROTOCOL_V10))
            .with(2, Value::string(&endpoint.user))
            .with(4, Value::Map(STRING, STRING, configuration));
        let reply = client.call("OpenSession", request, timeout)?;
        client.check(reply.strukt(1))?;
        client.protocol = reply.i32(2).unwrap_or(0);
        client.session = reply
            .strukt(3)
            .cloned()
            .ok_or_else(|| format!("{} opened no session", client.engine))?;
        Ok(client)
    }

    pub fn shutdown(&self) {
        self.transport.shutdown();
    }

    fn call(&mut self, method: &str, request: Struct, timeout: Duration) -> Result<Struct> {
        self.seq = self.seq.wrapping_add(1);
        let args = Struct::new().with(1, Value::Struct(request));
        let bytes = thrift::encode(method, CALL, self.seq, &args);
        let reply = self.transport.call(&bytes, timeout)?;
        if reply.kind == EXCEPTION {
            let message = reply.body.string(1).unwrap_or_default();
            return Err(format!("[{} thrift] {message}", self.engine));
        }
        if reply.name != method || reply.seq != self.seq {
            return Err(format!("{} answered a different call than {method}", self.engine));
        }
        // The result struct: field 0 holds the response.
        reply
            .body
            .strukt(0)
            .cloned()
            .ok_or_else(|| format!("{} sent no {method} response", self.engine))
    }

    /// An error for a TStatus that is not a success.
    fn check(&self, status: Option<&Struct>) -> Result<()> {
        let Some(status) = status else {
            return Err(format!("{} sent no status", self.engine));
        };
        match status.i32(1) {
            // SUCCESS, SUCCESS_WITH_INFO, STILL_EXECUTING.
            Some(0..=2) => Ok(()),
            _ => Err(error(
                self.engine,
                status.string(3).as_deref(),
                status.i32(4),
                status.string(5).as_deref(),
            )),
        }
    }

    fn session(&self) -> Value {
        Value::Struct(self.session.clone())
    }

    /// Start `sql`; the server gives up after `seconds`. Returns the
    /// TOperationHandle.
    pub fn execute(&mut self, sql: &str, seconds: u64, timeout: Duration) -> Result<Struct> {
        let request = Struct::new()
            .with(1, self.session())
            .with(2, Value::string(sql))
            .with(4, Value::Bool(true))
            .with(5, Value::I64(seconds.min(i64::MAX as u64) as i64));
        let reply = self.call("ExecuteStatement", request, timeout)?;
        self.check(reply.strukt(1))?;
        reply
            .strukt(2)
            .cloned()
            .ok_or_else(|| format!("{} sent no operation handle", self.engine))
    }

    /// The operation's state, or its error.
    pub fn state(&mut self, operation: &Struct, timeout: Duration) -> Result<i32> {
        let request = Struct::new().with(1, Value::Struct(operation.clone()));
        let reply = self.call("GetOperationStatus", request, timeout)?;
        self.check(reply.strukt(1))?;
        let state = reply.i32(2).unwrap_or(FINISHED);
        if state == ERROR {
            return Err(error(
                self.engine,
                reply.string(3).as_deref(),
                reply.i32(4),
                reply.string(5).as_deref(),
            ));
        }
        Ok(state)
    }

    /// The result's columns: each one's TColumnDesc.
    pub fn columns(&mut self, operation: &Struct, timeout: Duration) -> Result<Vec<Struct>> {
        let request = Struct::new().with(1, Value::Struct(operation.clone()));
        let reply = self.call("GetResultSetMetadata", request, timeout)?;
        self.check(reply.strukt(1))?;
        let columns = reply.strukt(2).and_then(|schema| schema.list(1)).unwrap_or_default();
        Ok(columns
            .iter()
            .filter_map(|c| match c {
                Value::Struct(s) => Some(s.clone()),
                _ => None,
            })
            .collect())
    }

    /// The next rows, at most `max_rows`: a TRowSet.
    pub fn fetch(&mut self, operation: &Struct, max_rows: usize, timeout: Duration) -> Result<Struct> {
        let request = Struct::new()
            .with(1, Value::Struct(operation.clone()))
            // FETCH_NEXT
            .with(2, Value::I32(0))
            .with(3, Value::I64(max_rows.min(i64::MAX as usize) as i64));
        let reply = self.call("FetchResults", request, timeout)?;
        self.check(reply.strukt(1))?;
        Ok(reply.strukt(3).cloned().unwrap_or_default())
    }

    pub fn cancel(&mut self, operation: &Struct, timeout: Duration) -> Result<()> {
        let request = Struct::new().with(1, Value::Struct(operation.clone()));
        let reply = self.call("CancelOperation", request, timeout)?;
        self.check(reply.strukt(1))
    }

    pub fn close_operation(&mut self, operation: &Struct, timeout: Duration) -> Result<()> {
        let request = Struct::new().with(1, Value::Struct(operation.clone()));
        let reply = self.call("CloseOperation", request, timeout)?;
        self.check(reply.strukt(1))
    }

    pub fn close(&mut self, timeout: Duration) {
        let request = Struct::new().with(1, self.session());
        let _ = self.call("CloseSession", request, timeout);
    }

    /// A metadata operation: `method` with the session and these optional
    /// string fields. Returns its TOperationHandle.
    pub fn metadata(&mut self, method: &str, fields: &[(i16, &str)], timeout: Duration) -> Result<Struct> {
        let mut request = Struct::new().with(1, self.session());
        for (id, value) in fields {
            request = request.with(*id, Value::string(value));
        }
        let reply = self.call(method, request, timeout)?;
        self.check(reply.strukt(1))?;
        reply
            .strukt(2)
            .cloned()
            .ok_or_else(|| format!("{} sent no operation handle", self.engine))
    }
}

/// `[<engine> <code>] message`: the SQLSTATE, else Hive's numeric error code.
fn error(engine: &str, sql_state: Option<&str>, code: Option<i32>, message: Option<&str>) -> String {
    let code = sql_state
        .filter(|s| s.len() == 5 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_string)
        .or_else(|| code.filter(|c| *c != 0).map(|c| c.to_string()))
        .unwrap_or_else(|| "error".into());
    let message = message.unwrap_or("the server reported an error");
    // HiveServer2 appends a Java stack trace after the first line or two.
    let message = message.split("\n\tat ").next().unwrap_or(message).trim();
    let message: String = message.chars().take(2000).collect();
    format!("[{engine} {code}] {message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_take_the_sqlstate_or_the_code() {
        assert_eq!(
            error(
                "Hive",
                Some("42S02"),
                Some(10001),
                Some("Table not found 'x'\n\tat org.Foo")
            ),
            "[Hive 42S02] Table not found 'x'"
        );
        assert_eq!(error("Impala", None, Some(3), Some("m")), "[Impala 3] m");
        assert_eq!(
            error("Spark", Some("42S02] x"), None, None),
            "[Spark error] the server reported an error"
        );
    }
}
