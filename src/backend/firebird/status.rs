//! Firebird's status vector: how the server reports an error. (DB-054)
//!
//! The server sends error codes and their arguments, never message text;
//! Firebird's own client looks the codes up in a message file. gridpnt
//! words the common ones itself and shows any other by number, so a
//! message reads `[Firebird 335544580] Dynamic SQL error; table unknown;
//! PEOPLE; at line 1, column 15`. The bracketed code is the most specific
//! one in the vector, and privacy mode reads only that code. (D-024)

use super::xdr::{Failure, Outcome, Source};

// Argument kinds in a status vector.
const ARG_END: i32 = 0;
const ARG_GDS: i32 = 1;
const ARG_STRING: i32 = 2;
const ARG_CSTRING: i32 = 3;
const ARG_NUMBER: i32 = 4;
const ARG_INTERPRETED: i32 = 5;
const ARG_WARNING: i32 = 18;
const ARG_SQL_STATE: i32 = 19;

/// The most items a status vector may hold before it is refused as
/// malformed; Firebird's are a few dozen at most.
const MAX_ITEMS: usize = 1024;

// Error codes gridpnt acts on.
pub const CANCELLED: i32 = 335_544_794;
pub const STATEMENT_TIMEOUT: i32 = 335_545_129;
pub const ATTACHMENT_TIMEOUT: i32 = 335_545_128;
pub const CONFIG_TIMEOUT: i32 = 335_545_127;
pub const LOGIN: i32 = 335_544_472;
pub const WIRE_CRYPT_INCOMPATIBLE: i32 = 335_545_064;
pub const WIRE_CRYPT_MISSING: i32 = 335_545_065;

/// Codes that only introduce or locate a more specific one.
const WRAPPERS: &[i32] = &[
    335_544_569, // Dynamic SQL error
    335_544_436, // SQL error code
    335_544_321, // arithmetic exception (followed by which one)
    335_544_382, // a free-text argument
    335_544_842, // a procedure's stack trace
    336_397_208, // line and column
    336_397_209, // unknown line and column
];

/// One item of a status vector.
#[derive(Debug, Clone, PartialEq)]
enum Item {
    Code(i32),
    Number(i32),
    Text(String),
    Interpreted(String),
    SqlState(String),
    Warning(i32),
    Other,
}

/// An error the server reported.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerError {
    /// The most specific error code.
    pub code: i32,
    /// Every error code, in order.
    pub codes: Vec<i32>,
    /// The codes worded with their arguments.
    pub text: String,
}

impl ServerError {
    /// `[Firebird <code>] text`, the form privacy mode reads. (D-024)
    pub fn message(&self) -> String {
        format!("[Firebird {}] {}", self.code, self.text)
    }

    pub fn has(&self, code: i32) -> bool {
        self.codes.contains(&code)
    }

    /// The server's statement timeout stopped the statement.
    pub fn is_timeout(&self) -> bool {
        [STATEMENT_TIMEOUT, ATTACHMENT_TIMEOUT, CONFIG_TIMEOUT]
            .iter()
            .any(|code| self.has(*code))
    }

    /// An error made from a code, for gridpnt's own tests and replies.
    pub fn from_code(code: i32) -> Self {
        let items = [Item::Code(code)];
        ServerError {
            code,
            codes: vec![code],
            text: render(&items),
        }
    }
}

/// Read a status vector and return the error it holds, if any. A vector
/// with only warnings, or a zero code, is success.
pub fn read(source: &mut impl Source) -> Outcome<Option<ServerError>> {
    let mut items = Vec::new();
    loop {
        if items.len() > MAX_ITEMS {
            return Err(Failure::broken("Firebird sent a malformed error"));
        }
        let kind = source.int()?;
        let item = match kind {
            ARG_END => break,
            ARG_GDS => Item::Code(source.int()?),
            ARG_NUMBER => Item::Number(source.int()?),
            ARG_STRING | ARG_CSTRING => Item::Text(text(&source.bytes()?)),
            ARG_INTERPRETED => Item::Interpreted(text(&source.bytes()?)),
            ARG_SQL_STATE => Item::SqlState(text(&source.bytes()?)),
            ARG_WARNING => Item::Warning(source.int()?),
            _ => {
                source.int()?;
                Item::Other
            }
        };
        items.push(item);
    }
    Ok(error(&items))
}

/// The error in `items`: present when an error code other than zero comes
/// before any warning.
fn error(items: &[Item]) -> Option<ServerError> {
    let end = items
        .iter()
        .position(|item| matches!(item, Item::Warning(_)))
        .unwrap_or(items.len());
    let items = &items[..end];
    let codes: Vec<i32> = items
        .iter()
        .filter_map(|item| match item {
            Item::Code(code) if *code != 0 => Some(*code),
            _ => None,
        })
        .collect();
    let first = *codes.first()?;
    let code = codes
        .iter()
        .copied()
        .find(|code| !WRAPPERS.contains(code))
        .unwrap_or(first);
    Some(ServerError {
        code,
        codes,
        text: render(items),
    })
}

/// Word each code with the arguments that follow it, joined by `; `.
fn render(items: &[Item]) -> String {
    let mut clauses: Vec<String> = Vec::new();
    let mut state = None;
    let mut i = 0;
    while i < items.len() {
        match &items[i] {
            Item::Code(0) => {}
            Item::Code(code) => {
                // The arguments are the numbers and strings up to the next code.
                let args: Vec<String> = items[i + 1..]
                    .iter()
                    .take_while(|item| matches!(item, Item::Number(_) | Item::Text(_)))
                    .map(|item| match item {
                        Item::Number(n) => n.to_string(),
                        Item::Text(t) => t.clone(),
                        _ => String::new(),
                    })
                    .collect();
                i += args.len();
                if *code != 335_544_436 {
                    clauses.push(word(*code, &args));
                }
            }
            Item::Interpreted(text) => clauses.push(text.clone()),
            Item::SqlState(code) => state = Some(code.clone()),
            Item::Number(_) | Item::Text(_) | Item::Warning(_) | Item::Other => {}
        }
        i += 1;
    }
    let mut out = clauses.join("; ");
    if out.is_empty() {
        out = "the server reported an error".into();
    }
    if let Some(state) = state {
        out.push_str(&format!(" (SQLSTATE {state})"));
    }
    out
}

/// gridpnt's wording for an error code, with its arguments in place.
fn word(code: i32, args: &[String]) -> String {
    let arg = |n: usize| args.get(n).map(String::as_str).unwrap_or("?");
    match code {
        // Usually followed by the specific error.
        335_544_321 => "arithmetic error, overflow or a value too long for its type".to_string(),
        335_544_323 => format!("file {} is not a valid database", arg(0)),
        335_544_334 => format!("cannot convert the string \"{}\"", arg(0)),
        335_544_336 => "deadlock".to_string(),
        335_544_344 => format!("I/O error during \"{}\" on file \"{}\"", arg(0), arg(1)),
        335_544_345 => "lock conflict".to_string(),
        335_544_347 => format!("invalid value for column {}: \"{}\"", arg(0), arg(1)),
        335_544_351 => "metadata update failed".to_string(),
        335_544_352 => format!("no {} permission on {} {}", arg(0), arg(1), arg(2)),
        335_544_361 => "attempted to change data in a read-only transaction".to_string(),
        335_544_375 => "database unavailable".to_string(),
        335_544_381 => "implementation limit exceeded".to_string(),
        335_544_382 | 335_544_842 | 335_545_016 => arg(0).to_string(),
        335_544_438 => format!("function {} is not defined", arg(0)),
        335_544_466 => format!("foreign key \"{}\" on table \"{}\" violated", arg(0), arg(1)),
        LOGIN => "the user name or password is not valid for this server".to_string(),
        335_544_517 => format!("exception {}", arg(0)),
        335_544_528 => format!("database {} is shut down", arg(0)),
        335_544_558 => format!("CHECK constraint {} on {} violated", arg(0), arg(1)),
        335_544_569 => "Dynamic SQL error".to_string(),
        335_544_570 => "invalid command".to_string(),
        335_544_578 => "column unknown".to_string(),
        335_544_580 => "table unknown".to_string(),
        335_544_581 => "procedure unknown".to_string(),
        335_544_586 => "function unknown".to_string(),
        335_544_608 => "unexpected end of statement".to_string(),
        335_544_634 => format!("unexpected token at line {}, column {}", arg(0), arg(1)),
        335_544_665 => format!("unique key \"{}\" on table \"{}\" violated", arg(0), arg(1)),
        335_544_676 => "not enough memory to sort".to_string(),
        335_544_708 => "ambiguous column reference".to_string(),
        335_544_721 => format!("cannot reach host \"{}\"", arg(0)),
        335_544_726 => "error reading from the connection".to_string(),
        335_544_727 => "error writing to the connection".to_string(),
        335_544_772 => "floating-point division by zero".to_string(),
        335_544_775 => "floating-point overflow".to_string(),
        335_544_778 => "integer division by zero".to_string(),
        335_544_779 => "integer overflow".to_string(),
        CANCELLED => "the operation was cancelled".to_string(),
        335_544_851 => format!("unexpected end of statement at line {}, column {}", arg(0), arg(1)),
        335_544_856 => "connection shut down".to_string(),
        335_544_913 => "value out of range for a date or time".to_string(),
        335_544_914 => "string too long for its target".to_string(),
        335_544_916 => "numeric value out of range".to_string(),
        335_545_029 => "the server's security database is not set up".to_string(),
        335_545_033 => format!("expected length {}, actual {}", arg(0), arg(1)),
        WIRE_CRYPT_INCOMPATIBLE => "the client's and the server's wire encryption settings do not match".to_string(),
        WIRE_CRYPT_MISSING => "the server requires wire encryption".to_string(),
        335_545_066 => format!("the server does not know the encryption key {}", arg(0)),
        335_545_067 => format!("the server does not support the encryption plugin {}", arg(0)),
        335_545_069 => "the login is missing data from the server".to_string(),
        335_545_106 => "the login failed (the server's firebird.log has details)".to_string(),
        335_545_115 => "a cursor can only be opened for a SELECT".to_string(),
        335_545_254 => format!("effective user is {}", arg(0)),
        CONFIG_TIMEOUT | ATTACHMENT_TIMEOUT | STATEMENT_TIMEOUT => "statement timeout expired".to_string(),
        336_003_085 => format!("ambiguous column name between {} and {}", arg(0), arg(1)),
        336_397_208 => format!("at line {}, column {}", arg(0), arg(1)),
        336_397_209 => "at an unknown line and column".to_string(),
        other => {
            if args.is_empty() {
                format!("error {other}")
            } else {
                format!("error {other}: {}", args.join(", "))
            }
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::firebird::xdr::{Packet, Slice};

    /// A status vector as the server sends it.
    fn vector(build: impl FnOnce(&mut Packet)) -> Vec<u8> {
        let mut p = Packet::new(ARG_GDS);
        build(&mut p);
        p.int(ARG_END);
        p.finish()
    }

    #[test]
    fn an_unknown_table_names_the_most_specific_code() {
        let raw = vector(|p| {
            p.int(335_544_569)
                .int(ARG_GDS)
                .int(335_544_436)
                .int(ARG_NUMBER)
                .int(-204)
                .int(ARG_GDS)
                .int(335_544_580)
                .int(ARG_GDS)
                .int(335_544_382)
                .int(ARG_STRING)
                .bytes(b"PEOPLE")
                .int(ARG_GDS)
                .int(336_397_208)
                .int(ARG_NUMBER)
                .int(1)
                .int(ARG_NUMBER)
                .int(15);
        });
        let error = read(&mut Slice::new(&raw)).unwrap().unwrap();
        assert_eq!(error.code, 335_544_580);
        assert_eq!(
            error.message(),
            "[Firebird 335544580] Dynamic SQL error; table unknown; PEOPLE; at line 1, column 15"
        );
    }

    #[test]
    fn success_and_warnings_are_not_errors() {
        let ok = vector(|p| {
            p.int(0);
        });
        assert_eq!(read(&mut Slice::new(&ok)).unwrap(), None);
        let warned = vector(|p| {
            p.int(0).int(ARG_WARNING).int(336_068_855).int(ARG_STRING).bytes(b"x");
        });
        assert_eq!(read(&mut Slice::new(&warned)).unwrap(), None);
    }

    #[test]
    fn timeouts_cancels_and_unknown_codes_are_recognised() {
        let raw = vector(|p| {
            p.int(CANCELLED).int(ARG_GDS).int(STATEMENT_TIMEOUT);
        });
        let error = read(&mut Slice::new(&raw)).unwrap().unwrap();
        assert!(error.is_timeout() && error.has(CANCELLED));
        assert_eq!(error.code, CANCELLED);
        let raw = vector(|p| {
            p.int(335_599_999)
                .int(ARG_STRING)
                .bytes(b"a")
                .int(ARG_NUMBER)
                .int(7)
                .int(ARG_SQL_STATE)
                .bytes(b"HY000");
        });
        let error = read(&mut Slice::new(&raw)).unwrap().unwrap();
        assert_eq!(
            error.message(),
            "[Firebird 335599999] error 335599999: a, 7 (SQLSTATE HY000)"
        );
        // Arithmetic errors name the specific one.
        let raw = vector(|p| {
            p.int(335_544_321).int(ARG_GDS).int(335_544_778);
        });
        assert_eq!(read(&mut Slice::new(&raw)).unwrap().unwrap().code, 335_544_778);
        // An interpreted message stands as it is.
        let raw = vector(|p| {
            p.int(335_544_517)
                .int(ARG_STRING)
                .bytes(b"E_BAD")
                .int(ARG_INTERPRETED)
                .bytes(b"custom text");
        });
        assert_eq!(
            read(&mut Slice::new(&raw)).unwrap().unwrap().text,
            "exception E_BAD; custom text"
        );
    }

    #[test]
    fn a_runaway_or_truncated_vector_is_refused() {
        let mut endless = Vec::new();
        for _ in 0..2000 {
            endless.extend_from_slice(&ARG_NUMBER.to_be_bytes());
            endless.extend_from_slice(&1i32.to_be_bytes());
        }
        assert!(read(&mut Slice::new(&endless)).is_err());
        assert!(read(&mut Slice::new(&[0, 0, 0, 1, 0, 0])).is_err());
    }
}
