//! Procedural code as the dialects of wave L3 write it (T-SQL, PL/SQL,
//! Db2's SQL PL, HANA's SQLScript, Teradata's stored procedures and
//! Firebird's PSQL): blocks, conditions, loops, declarations and labels,
//! read for their structure. Each dialect's grammar picks the pieces its
//! language has.
//!
//! A document is cut into statements at every `;` the guard reads, so a
//! block whose statements end in `;` reaches the parser in pieces: `BEGIN
//! SELECT ...`, then `END IF`, then `END`. Each piece is read on its own: a
//! block or condition opened in a piece runs to its end, and a piece may
//! start with what closes or continues one (`END`, `ELSE`, `EXCEPTION`,
//! `WHEN ... THEN`). Neither is an error; only within one piece, as in
//! T-SQL written without semicolons, is the structure whole.

use crate::lsp::sql::grammar::{self, column_list, expr, other, query, starts_query, types};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Marker};

/// Statements, each read by the dialect's grammar, until `stop` holds or
/// the text ends.
pub fn statements(p: &mut P<'_>, stop: &dyn Fn(&P<'_>) -> bool) {
    loop {
        if stop(p) {
            break;
        }
        if p.at_end() {
            // At the cursor: what may start a statement here.
            if p.at_cursor() {
                grammar::body(p);
            }
            break;
        }
        let at = p.offset();
        grammar::body(p);
        if p.offset() == at {
            p.err_bump(format!("unexpected {}", p.describe()));
        }
    }
}

/// One statement, read by the dialect's grammar, as the body of a
/// condition or loop that takes one (T-SQL's `IF`, PSQL's `WHILE`).
pub fn one_statement(p: &mut P<'_>) {
    if p.at_end() && !p.at_cursor() {
        return;
    }
    let at = p.offset();
    if p.enter() {
        grammar::body(p);
        p.leave();
    }
    if p.offset() == at && !p.at_end() {
        p.err_bump(format!("expected a statement, found {}", p.describe()));
    }
}

/// What a dialect's blocks are made of.
pub struct Blocks {
    /// Words that may follow `BEGIN` (`TRY`, `ATOMIC`, `NOT ATOMIC`).
    pub after_begin: &'static [&'static [&'static str]],
    /// Whether `EXCEPTION` and its handlers may end a block (PL/SQL).
    pub exception: bool,
    /// Words that may follow `END` on its line (`TRY`, `CATCH`), and
    /// whether a name may (PL/SQL's `END my_proc`, a label).
    pub after_end: &'static [&'static str],
    pub end_name: bool,
}

/// `BEGIN [words] statements [EXCEPTION handlers] END [words]` as
/// `BLOCK`, the parser at `BEGIN`. `m`, when given, holds what came before
/// (`DECLARE` and its declarations, `EXECUTE BLOCK ... AS`).
pub fn block(p: &mut P<'_>, m: Option<Marker>, blocks: &Blocks) -> CompletedMarker {
    let m = m.unwrap_or_else(|| p.start());
    p.bump_kw();
    for phrase in blocks.after_begin {
        if p.eat_kws(phrase) {
            break;
        }
    }
    if p.enter() {
        let exception = blocks.exception;
        statements(p, &|p| p.at_kw("END") || (exception && p.at_kw("EXCEPTION")));
        if exception && p.at_kw("EXCEPTION") {
            p.bump_kw();
            handlers(p);
        }
        p.leave();
    }
    if p.at_kw("END") {
        end(p, blocks);
    }
    p.done(m, BLOCK)
}

/// `END` and what may follow it on its line.
fn end(p: &mut P<'_>, blocks: &Blocks) {
    p.bump_kw();
    if p.at_end() {
        // At the cursor: the words that may follow.
        for word in blocks.after_end {
            p.at_kw(word);
        }
        return;
    }
    if p.starts_line(0) {
        return;
    }
    if blocks.after_end.iter().any(|w| p.nth_kw(0, w)) {
        p.bump_kw();
    } else if blocks.end_name && matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && !ends_line_statement(p) {
        p.name(Role::NewName);
    }
}

/// Whether the word here starts a statement, so it is not the name after
/// `END`.
fn ends_line_statement(p: &P<'_>) -> bool {
    STATEMENT_WORDS.iter().any(|w| p.nth_kw(0, w))
}

/// Words a statement of any of these dialects starts with.
const STATEMENT_WORDS: &[&str] = &[
    "BEGIN",
    "CALL",
    "CLOSE",
    "COMMIT",
    "CREATE",
    "DECLARE",
    "DELETE",
    "DROP",
    "ELSE",
    "ELSEIF",
    "ELSIF",
    "END",
    "EXCEPTION",
    "EXEC",
    "EXECUTE",
    "EXIT",
    "FETCH",
    "FOR",
    "GO",
    "IF",
    "INSERT",
    "LOOP",
    "MERGE",
    "OPEN",
    "RETURN",
    "ROLLBACK",
    "SELECT",
    "SET",
    "UPDATE",
    "WHEN",
    "WHILE",
    "WITH",
];

/// A piece that closes a block or condition begun in an earlier piece:
/// `END`, `END IF`, `END LOOP`, `END TRY`, `END my_proc`, as `BLOCK`.
pub fn stray_end(p: &mut P<'_>, closes: &[&str], end_name: bool) {
    let m = p.start();
    p.bump_kw();
    if !p.at_end() && !p.starts_line(0) {
        if closes.iter().any(|w| p.nth_kw(0, w)) {
            p.bump_kw();
        }
        // `END my_proc`, `END LOOP outer`.
        if end_name
            && matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME)
            && !p.starts_line(0)
            && !ends_line_statement(p)
        {
            p.name(Role::NewName);
        }
    } else if p.at_end() {
        for word in closes {
            p.at_kw(word);
        }
    }
    p.done(m, BLOCK);
}

/// PL/SQL's exception handlers: `WHEN name [OR name] THEN statements`,
/// each a `CONTROL_STMT`, up to `END`.
pub fn handlers(p: &mut P<'_>) {
    while p.at_kw("WHEN") {
        when_then(p, &|p| p.at_kw("WHEN") || p.at_kw("END"));
    }
}

/// `WHEN condition THEN statements` up to `stop`: an exception handler, a
/// branch of a `CASE` statement, or such a piece on its own.
pub fn when_then(p: &mut P<'_>, stop: &dyn Fn(&P<'_>) -> bool) {
    let m = p.start();
    p.bump_kw();
    // `WHEN NO_DATA_FOUND OR TOO_MANY_ROWS`, `WHEN x > 1`.
    expr::expr(p);
    if p.expect_kw("THEN") && p.enter() {
        statements(p, stop);
        p.leave();
    }
    p.done(m, CONTROL_STMT);
}

/// `IF condition THEN statements {ELSIF | ELSEIF condition THEN
/// statements} [ELSE statements] END IF` as `CONTROL_STMT` (PL/SQL, SQL
/// PL, SQLScript, Teradata), or the part of one a piece holds.
pub fn if_then(p: &mut P<'_>) {
    let m = p.start();
    branches(p);
    p.done(m, CONTROL_STMT);
}

/// What follows `IF`, `ELSIF` or `ELSE`, the parser at that word: the
/// condition and its statements, and the branches after, to `END IF`.
pub fn branches(p: &mut P<'_>) {
    loop {
        // At `IF`, `ELSIF`, `ELSEIF` or `ELSE`.
        let condition = !p.nth_kw(0, "ELSE");
        p.bump_kw();
        if condition {
            expr::expr(p);
            p.expect_kw("THEN");
        }
        if p.enter() {
            statements(p, &|p| p.at_any_kw(&["ELSIF", "ELSEIF", "ELSE"]) || p.at_kw("END"));
            p.leave();
        }
        if p.at_any_kw(&["ELSIF", "ELSEIF", "ELSE"]) {
            continue;
        }
        if p.at_kw("END") {
            p.bump_kw();
            p.eat_kw("IF");
        }
        break;
    }
}

/// A loop whose statements run between `open` (`LOOP` or `DO`) and `END
/// close`, its header read by the caller; or, for the dialects whose loop
/// takes one statement (`one`), that statement.
pub fn loop_body(p: &mut P<'_>, open: &str, close: &str, one: bool) {
    if !p.eat_kw(open) {
        if !p.at_end() {
            p.error(format!("expected `{open}`, found {}", p.describe()));
        }
        return;
    }
    if one {
        one_statement(p);
        return;
    }
    if p.enter() {
        statements(p, &|p| p.at_kw("END") || (close == "REPEAT" && p.at_kw("UNTIL")));
        p.leave();
    }
    if close == "REPEAT" && p.eat_kw("UNTIL") {
        expr::expr(p);
    }
    if p.at_kw("END") {
        p.bump_kw();
        if !p.eat_kw(close) && !p.at_end() {
            p.error(format!("expected `{close}`, found {}", p.describe()));
        }
        // `END LOOP outer`
        if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && !p.starts_line(0) && !ends_line_statement(p) {
            p.name(Role::NewName);
        }
    }
}

/// The words of a loop's header up to `open`, with a bracketed query read
/// as one (`FOR r IN (SELECT ...) LOOP`, `FOR i IN 1 .. 10 LOOP`).
pub fn header_until(p: &mut P<'_>, open: &str) {
    while !p.at_end() && !p.at_kw(open) {
        if p.at(L_PAREN) && starts_query(p, 1) {
            grammar::subquery(p);
        } else if p.at(L_PAREN) {
            expr::paren(p);
        } else {
            p.bump_token();
        }
    }
}

/// A name a declaration or parameter binds, as `VARIABLE`: a word, a
/// quoted name, or a `@name` or `:name` parameter.
pub fn variable(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        p.at_any_name(Role::NewName);
        return false;
    }
    let kind = p.current();
    if !matches!(kind, IDENT | SyntaxKind::QUOTED_NAME | PARAMETER) {
        return false;
    }
    let m = p.start();
    p.bump_as(kind);
    p.done(m, VARIABLE);
    true
}

/// A declared type: a type name, a `%TYPE` or `%ROWTYPE` of PL/SQL, or
/// Firebird's `TYPE OF [COLUMN] name`.
pub fn declared_type(p: &mut P<'_>) {
    if p.nth_kw(0, "TYPE") && p.nth_kw(1, "OF") {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        p.eat_kw("COLUMN");
        grammar::object_path(p, Role::Type);
        p.done(m, TYPE);
        return;
    }
    if !types::type_name(p) {
        p.error(format!("expected a type, found {}", p.describe()));
        return;
    }
    if p.at_op("%") && (p.nth_kw(1, "TYPE") || p.nth_kw(1, "ROWTYPE")) {
        p.bump();
        p.bump_as(TYPE_WORD);
    }
}

/// The rest of one declaration after its name: `CURSOR ... FOR query`,
/// `EXCEPTION`, `CONDITION ...`, `TABLE (columns)`, or `[CONSTANT] type
/// [NOT NULL] [:= | = | DEFAULT value]`.
pub fn declaration_rest(p: &mut P<'_>) {
    if p.at_kw("CURSOR") || (p.at_any_kw(&["ASENSITIVE", "INSENSITIVE", "SENSITIVE", "SCROLL"]) && cursor_ahead(p)) {
        cursor_rest(p);
        return;
    }
    if p.eat_kw("EXCEPTION") {
        return;
    }
    if p.at_kw("CONDITION") {
        p.bump_kw();
        other::words_until(p, |_| false);
        return;
    }
    if p.at_kw("TABLE") && p.nth(1) == L_PAREN {
        p.bump_kw();
        grammar::ddl::elements(p);
        return;
    }
    p.eat_kw("CONSTANT");
    if p.at_end() || p.at(COMMA) {
        return;
    }
    declared_type(p);
    if p.at_kws(&["NOT", "NULL"]) {
        p.bump_kw();
        p.bump_kw();
    }
    if p.eat_op(":=") || p.eat_op("=") || p.eat_kw("DEFAULT") {
        expr::expr(p);
    }
}

fn cursor_ahead(p: &P<'_>) -> bool {
    (1..4).any(|n| p.nth_kw(n, "CURSOR"))
}

/// `[options] CURSOR [options] {FOR | IS} query` of a cursor declaration,
/// the parser at its first option or `CURSOR`.
pub fn cursor_rest(p: &mut P<'_>) {
    while !p.at_end() && !p.at_kw("FOR") && !p.at_kw("IS") && !starts_query(p, 0) {
        if p.at(L_PAREN) {
            // PL/SQL's and HANA's cursor parameters.
            parameters(p);
        } else {
            p.bump_token();
        }
    }
    if p.eat_kw("FOR") || p.eat_kw("IS") {
        // `FOR UPDATE [OF ...]` of a T-SQL cursor follows its query.
        if starts_query(p, 0) {
            query::query(p);
        } else if !p.at_end() {
            p.error(format!("expected a query, found {}", p.describe()));
        }
    } else if starts_query(p, 0) {
        query::query(p);
    }
}

/// A routine's or cursor's parameters, `(name [mode] type [default], ...)`,
/// each name a `VARIABLE`.
pub fn parameters(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(m, COLUMN_LIST);
        return;
    }
    while !p.at_end() && !p.at(R_PAREN) {
        parameter(p, &|p| p.at(COMMA) || p.at(R_PAREN));
        if !p.eat(COMMA) {
            break;
        }
    }
    p.leave();
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `,` or `)`, found {}", p.describe()), |p| {
            p.at(R_PAREN)
        });
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, COLUMN_LIST);
}

/// One parameter: `[IN | OUT | INOUT | IN OUT] name [mode] type [NOT NULL]
/// [= | := | DEFAULT value] [OUTPUT | READONLY]`, read up to `stop`.
pub fn parameter(p: &mut P<'_>, stop: &dyn Fn(&P<'_>) -> bool) {
    let mode = |p: &P<'_>| ["IN", "OUT", "INOUT"].iter().any(|w| p.nth_kw(0, w));
    // A mode before the name (SQL PL, SQLScript): `IN p_id INTEGER`.
    while mode(p) && matches!(p.nth(1), IDENT | PARAMETER | SyntaxKind::QUOTED_NAME) && !p.nth_kw(1, "OUT") {
        p.bump_kw();
    }
    if p.nth_kw(0, "IN") && p.nth_kw(1, "OUT") {
        p.bump_kw();
        p.bump_kw();
    }
    if !variable(p) {
        if !p.at_end() && !stop(p) {
            p.recover(format!("expected a parameter, found {}", p.describe()), stop);
        }
        return;
    }
    // PL/SQL writes the mode after the name: `p_id IN NUMBER`.
    while mode(p) || p.nth_kw(0, "NOCOPY") {
        p.bump_kw();
    }
    if p.nth_kw(0, "AS") {
        // T-SQL's `@p AS int`.
        p.bump_kw();
    }
    if !stop(p) && !p.at_end() {
        if p.at_kw("TABLE") && p.nth(1) == L_PAREN {
            p.bump_kw();
            grammar::ddl::elements(p);
        } else {
            declared_type(p);
        }
    }
    while !p.at_end() && !stop(p) {
        if p.eat_op("=") || p.eat_op(":=") || p.eat_kw("DEFAULT") {
            expr::expr(p);
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
}

/// A label and the statement it labels (`outer: LOOP ...`, `<<outer>>
/// LOOP ...`). False when no label starts here.
pub fn labeled(p: &mut P<'_>) -> bool {
    if !label(p) {
        return false;
    }
    if !p.at_end() {
        one_statement(p);
    }
    true
}

/// A label before a statement: `name:` (T-SQL, SQL PL) or `<<name>>`
/// (PL/SQL), as `LABEL`. False when none starts here.
pub fn label(p: &mut P<'_>) -> bool {
    if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && p.nth_op(1, ":") {
        let m = p.start();
        p.name(Role::NewName);
        p.bump();
        p.done(m, LABEL);
        return true;
    }
    if p.at_op("<<") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) && p.nth_op(2, ">>") {
        let m = p.start();
        p.bump();
        p.name(Role::NewName);
        p.bump();
        p.done(m, LABEL);
        return true;
    }
    false
}

/// An assignment to a name (`total := total + 1`, PSQL's `x = 1`), or,
/// where the language has them (`calls`), a procedure called as a
/// statement (PL/SQL's `pkg.proc(1)`, `proc`): false when neither starts
/// here.
pub fn call_or_assignment(p: &mut P<'_>, assign: &[&str], calls: bool) -> bool {
    if !matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME | PARAMETER) {
        return false;
    }
    // The target: a name path with subscripts (`t(i).x`).
    let mut n = 0;
    loop {
        if !matches!(p.nth(n), IDENT | SyntaxKind::QUOTED_NAME | PARAMETER) {
            return false;
        }
        n += 1;
        if p.nth(n) == L_PAREN {
            match after_parens(p, n) {
                Some(after) => n = after,
                None => break,
            }
        }
        if p.nth(n) != DOT {
            break;
        }
        n += 1;
    }
    let assigns = assign.iter().any(|op| p.nth_op(n, op));
    let call = calls && !assigns && (p.nth(n) == SyntaxKind::EOF || p.starts_line(n));
    if !assigns && !call {
        return false;
    }
    let m = p.start();
    if assigns {
        let target = p.start();
        while !p.at_end() && !assign.iter().any(|op| p.at_op(op)) {
            if p.at(L_PAREN) {
                p.bump_balanced();
            } else {
                p.bump();
            }
        }
        p.done(target, COLUMN_REF);
        p.bump();
        // SQLScript's table variables take a query: `t = SELECT ...`.
        if starts_query(p, 0) && !p.at(L_PAREN) {
            query::query(p);
        } else {
            expr::expr(p);
        }
        p.done(m, SET_STMT);
    } else {
        expr::expr(p);
        p.done(m, CALL_STMT);
    }
    true
}

/// The place after the bracket closing the one at `n`, if it closes.
pub fn after_parens(p: &P<'_>, n: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = n;
    loop {
        match p.nth(at) {
            L_PAREN => depth += 1,
            R_PAREN => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            SyntaxKind::EOF => return None,
            _ => {}
        }
        at += 1;
    }
}

/// `{CONTINUE | EXIT | UNDO} HANDLER FOR condition, ... statement` of a
/// `DECLARE` (SQL PL, SQLScript, Teradata), the parser at its first word.
pub fn handler(p: &mut P<'_>) {
    p.bump_kw();
    p.expect_kw("HANDLER");
    if p.expect_kw("FOR") {
        loop {
            if p.at_kws(&["NOT", "FOUND"]) {
                p.bump_kw();
                p.bump_kw();
            } else if p.at_kw("SQLSTATE") {
                p.bump_kw();
                p.eat_kw("VALUE");
                p.eat(SyntaxKind::STRING);
            } else if p.at_kw("SQL_ERROR_CODE") {
                p.bump_kw();
                p.eat(SyntaxKind::NUMBER);
            } else if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
                p.bump_token();
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    one_statement(p);
}

/// `INTO variable, ...` after a select list, where it fills procedural
/// variables (`INTO v_total`, `INTO :total`), never a new table, as
/// `INTO_CLAUSE`.
pub fn select_into(p: &mut P<'_>) -> bool {
    if !p.at_kw("INTO") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    super::oracle::into_targets(p);
    p.done(m, INTO_CLAUSE);
    true
}

/// The column list after a name, where one stands (`INSERT INTO t (a)`).
pub fn maybe_columns(p: &mut P<'_>, role: Role) {
    if p.at(L_PAREN) && !starts_query(p, 1) {
        column_list(p, role);
    }
}

// ---------------------------------------------------------------------------
// The SQL/PSM family: Db2's SQL PL, Teradata's stored procedures and HANA's
// SQLScript.
// ---------------------------------------------------------------------------

/// What a statement of the SQL/PSM family may start with, offered where one
/// may start.
pub const PSM_STATEMENTS: &[&str] = &[
    "BEGIN", "CALL", "CASE", "CLOSE", "DECLARE", "ELSE", "ELSEIF", "END", "FETCH", "FOR", "GET", "IF", "ITERATE",
    "LEAVE", "LOOP", "OPEN", "REPEAT", "RESIGNAL", "RETURN", "SET", "SIGNAL", "WHILE",
];

/// The blocks of the SQL/PSM family: `BEGIN [[NOT] ATOMIC] ... END
/// [label]`.
pub const PSM_BLOCKS: Blocks = Blocks {
    after_begin: &[
        &["NOT", "ATOMIC"],
        &["ATOMIC"],
        &["AUTONOMOUS", "TRANSACTION"],
        &["SEQUENTIAL", "EXECUTION"],
    ],
    exception: false,
    after_end: &["IF", "WHILE", "FOR", "LOOP", "REPEAT", "CASE"],
    end_name: true,
};

/// A statement of the SQL/PSM family, if one starts here: blocks,
/// conditions, loops, declarations, `LEAVE`, `ITERATE`, `RETURN`,
/// `SIGNAL`, cursors and labels.
pub fn psm_statement(p: &mut P<'_>) -> bool {
    if labeled(p) {
        return true;
    }
    if p.current() != IDENT {
        return false;
    }
    let word = p.text().to_ascii_uppercase();
    match word.as_str() {
        "BEGIN" if !["TRANSACTION", "WORK", "TRAN"].iter().any(|w| p.nth_kw(1, w)) => {
            block(p, None, &PSM_BLOCKS);
        }
        "END" if !["TRANSACTION", "WORK"].iter().any(|w| p.nth_kw(1, w)) => {
            stray_end(p, PSM_BLOCKS.after_end, true);
        }
        "IF" | "ELSEIF" | "ELSE" => if_then(p),
        "WHILE" => {
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            loop_body(p, "DO", "WHILE", false);
            p.done(m, CONTROL_STMT);
        }
        "FOR" => psm_for(p),
        "LOOP" => {
            let m = p.start();
            loop_body(p, "LOOP", "LOOP", false);
            p.done(m, CONTROL_STMT);
        }
        "REPEAT" => {
            let m = p.start();
            loop_body(p, "REPEAT", "REPEAT", false);
            p.done(m, CONTROL_STMT);
        }
        "LEAVE" | "ITERATE" => {
            let m = p.start();
            p.bump_kw();
            p.name(Role::NewName);
            p.done(m, CONTROL_STMT);
        }
        "RETURN" => {
            let m = p.start();
            p.bump_kw();
            if !p.at_end() {
                if starts_query(p, 0) {
                    query::query(p);
                } else {
                    expr::expr(p);
                }
            }
            p.done(m, CONTROL_STMT);
        }
        "DECLARE" => psm_declare(p),
        "CASE" => {
            let m = p.start();
            p.bump_kw();
            if !p.at_kw("WHEN") {
                expr::expr(p);
            }
            while p.at_kw("WHEN") {
                when_then(p, &|p| p.at_kw("WHEN") || p.at_kw("ELSE") || p.at_kw("END"));
            }
            if p.eat_kw("ELSE") {
                statements(p, &|p| p.at_kw("END"));
            }
            if p.eat_kw("END") {
                p.eat_kw("CASE");
            }
            p.done(m, CONTROL_STMT);
        }
        "SIGNAL" | "RESIGNAL" | "OPEN" | "CLOSE" => {
            let m = p.start();
            p.bump_kw();
            other::words_until(p, |_| false);
            p.done(m, OTHER_STMT);
        }
        "GET" if p.nth_kw(1, "DIAGNOSTICS") => {
            let m = p.start();
            p.bump_kw();
            other::words_until(p, |_| false);
            p.done(m, OTHER_STMT);
        }
        "FETCH" if !(p.nth_kw(1, "FIRST") || p.nth_kw(1, "NEXT")) || p.nth_kw(2, "FROM") => {
            let m = p.start();
            p.bump_kw();
            while !p.at_end() && !p.at_kw("INTO") {
                p.bump_token();
            }
            if p.eat_kw("INTO") {
                super::oracle::into_targets(p);
            }
            p.done(m, OTHER_STMT);
        }
        _ => return false,
    }
    true
}

/// `FOR v AS [c CURSOR FOR] query DO ... END FOR`, and SQLScript's `FOR i
/// IN a .. b DO` and `FOR r AS c DO`.
fn psm_for(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    variable(p);
    if p.eat_kw("AS") {
        if starts_query(p, 0) {
            query::query(p);
        } else {
            // A cursor: `c CURSOR [WITH HOLD] FOR query`, or SQLScript's
            // declared one, `c [(arguments)]`.
            p.name(Role::NewName);
            if p.at(L_PAREN) {
                expr::paren(p);
            } else if !p.at_kw("DO") {
                cursor_rest(p);
            }
        }
    } else if p.eat_kw("IN") {
        p.eat_kw("REVERSE");
        header_until(p, "DO");
    }
    loop_body(p, "DO", "FOR", false);
    p.done(m, CONTROL_STMT);
}

/// `DECLARE` in the SQL/PSM family: variables (`DECLARE a, b INT DEFAULT
/// 0`, `DECLARE v INT := 0`), conditions, cursors (`DECLARE c CURSOR WITH
/// HOLD FOR ...`, `DECLARE CURSOR c FOR ...`), handlers and Db2's global
/// temporary tables.
pub fn psm_declare(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_any_kw(&["CONTINUE", "EXIT", "UNDO"]) && p.nth_kw(1, "HANDLER") {
        handler(p);
    } else if p.at_kw("CURSOR") {
        p.bump_kw();
        variable(p);
        cursor_rest(p);
    } else if p.at_kws(&["GLOBAL", "TEMPORARY"]) {
        other::words_until(p, |_| false);
    } else if variable(p) {
        while p.at(COMMA) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
            p.bump();
            variable(p);
        }
        declaration_rest(p);
    } else if !p.at_cursor() {
        p.error(format!("expected a variable, found {}", p.describe()));
    }
    p.done(m, DECLARE_STMT);
}
