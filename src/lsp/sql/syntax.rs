//! The SQL tree's own kinds, and what they mean to the generic features.
//!
//! Tokens keep the shared kinds where there is one (strings, numbers,
//! comments, quoted names). The lexer reads every word as `IDENT`; the
//! parser decides what each one is, taking it as `KEYWORD`, `IDENT`,
//! `FUNCTION_NAME` or `TYPE_WORD`, since most SQL keywords are names too
//! in some places.

use crate::lsp::features::{KindTable, SymbolKind, TokenType};
use crate::lsp::syntax::{Element, Node, SyntaxKind};

const fn k(n: u16) -> SyntaxKind {
    SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + n)
}

// Tokens.
pub const KEYWORD: SyntaxKind = k(0);
pub const IDENT: SyntaxKind = k(1);
/// The name in a function call.
pub const FUNCTION_NAME: SyntaxKind = k(2);
/// A bind parameter or variable: `$1`, `?`, `:name`, `@name`.
pub const PARAMETER: SyntaxKind = k(3);
/// A word of a type name.
pub const TYPE_WORD: SyntaxKind = k(4);
pub const OPERATOR: SyntaxKind = k(5);
pub const COMMA: SyntaxKind = k(6);
pub const DOT: SyntaxKind = k(7);
pub const L_PAREN: SyntaxKind = k(8);
pub const R_PAREN: SyntaxKind = k(9);
pub const L_BRACK: SyntaxKind = k(10);
pub const R_BRACK: SyntaxKind = k(11);
pub const L_BRACE: SyntaxKind = k(12);
pub const R_BRACE: SyntaxKind = k(13);
/// A word taken as a keyword in text the grammar reads only as words
/// (`GRANT ...`, table options): shown as a keyword, but the formatter
/// leaves its case alone, as it could be a name.
pub const SOFT_KEYWORD: SyntaxKind = k(14);

// Statements. Every statement's tree is a shared `STATEMENT` holding one
// of these (and an `ERROR` node for anything left over).
pub const QUERY: SyntaxKind = k(20);
pub const INSERT_STMT: SyntaxKind = k(21);
pub const UPDATE_STMT: SyntaxKind = k(22);
pub const DELETE_STMT: SyntaxKind = k(23);
pub const MERGE_STMT: SyntaxKind = k(24);
pub const CREATE_TABLE: SyntaxKind = k(25);
pub const CREATE_VIEW: SyntaxKind = k(26);
pub const CREATE_INDEX: SyntaxKind = k(27);
pub const CREATE_OTHER: SyntaxKind = k(28);
pub const ALTER_STMT: SyntaxKind = k(29);
pub const DROP_STMT: SyntaxKind = k(30);
pub const EXPLAIN_STMT: SyntaxKind = k(31);
pub const DESCRIBE_STMT: SyntaxKind = k(32);
pub const SHOW_STMT: SyntaxKind = k(33);
pub const SET_STMT: SyntaxKind = k(34);
pub const PRAGMA_STMT: SyntaxKind = k(35);
pub const USE_STMT: SyntaxKind = k(36);
pub const TRANSACTION_STMT: SyntaxKind = k(37);
pub const CALL_STMT: SyntaxKind = k(38);
pub const TRUNCATE_STMT: SyntaxKind = k(39);
/// A statement read only as words and brackets (`GRANT`, `VACUUM`, ...).
pub const OTHER_STMT: SyntaxKind = k(40);

// Queries.
pub const WITH_CLAUSE: SyntaxKind = k(50);
pub const CTE: SyntaxKind = k(51);
pub const COLUMN_LIST: SyntaxKind = k(52);
pub const SET_OP: SyntaxKind = k(53);
pub const SELECT_CORE: SyntaxKind = k(54);
pub const SELECT_CLAUSE: SyntaxKind = k(55);
pub const SELECT_ITEM: SyntaxKind = k(56);
pub const STAR: SyntaxKind = k(57);
pub const FROM_CLAUSE: SyntaxKind = k(58);
pub const JOIN_EXPR: SyntaxKind = k(59);
pub const JOIN_CLAUSE: SyntaxKind = k(60);
pub const JOIN_CONDITION: SyntaxKind = k(61);
pub const TABLE_REF: SyntaxKind = k(62);
pub const ALIAS: SyntaxKind = k(63);
pub const WHERE_CLAUSE: SyntaxKind = k(64);
pub const GROUP_BY_CLAUSE: SyntaxKind = k(65);
pub const GROUPING_ELEMENT: SyntaxKind = k(66);
pub const HAVING_CLAUSE: SyntaxKind = k(67);
pub const WINDOW_CLAUSE: SyntaxKind = k(68);
pub const WINDOW_DEF: SyntaxKind = k(69);
pub const WINDOW_SPEC: SyntaxKind = k(70);
pub const QUALIFY_CLAUSE: SyntaxKind = k(71);
pub const ORDER_BY_CLAUSE: SyntaxKind = k(72);
pub const ORDER_ITEM: SyntaxKind = k(73);
pub const LIMIT_CLAUSE: SyntaxKind = k(74);
pub const OFFSET_CLAUSE: SyntaxKind = k(75);
pub const FETCH_CLAUSE: SyntaxKind = k(76);
pub const LOCK_CLAUSE: SyntaxKind = k(77);
pub const INTO_CLAUSE: SyntaxKind = k(78);
pub const VALUES_CLAUSE: SyntaxKind = k(79);
/// A parenthesised query, wherever it stands.
pub const SUBQUERY: SyntaxKind = k(80);
/// A clause only some dialects have (`LOCK IN SHARE MODE`, `USING
/// SAMPLE`).
pub const DIALECT_CLAUSE: SyntaxKind = k(81);
pub const FRAME_CLAUSE: SyntaxKind = k(82);

// Expressions.
pub const BINARY_EXPR: SyntaxKind = k(90);
pub const UNARY_EXPR: SyntaxKind = k(91);
pub const IS_EXPR: SyntaxKind = k(92);
pub const BETWEEN_EXPR: SyntaxKind = k(93);
pub const IN_EXPR: SyntaxKind = k(94);
pub const LIKE_EXPR: SyntaxKind = k(95);
pub const CASE_EXPR: SyntaxKind = k(96);
pub const WHEN_CLAUSE: SyntaxKind = k(97);
pub const CAST_EXPR: SyntaxKind = k(98);
pub const TYPE: SyntaxKind = k(99);
pub const CALL_EXPR: SyntaxKind = k(100);
pub const ARG_LIST: SyntaxKind = k(101);
pub const NAMED_ARG: SyntaxKind = k(102);
pub const FILTER_CLAUSE: SyntaxKind = k(103);
pub const WITHIN_GROUP: SyntaxKind = k(104);
pub const OVER_CLAUSE: SyntaxKind = k(105);
pub const COLUMN_REF: SyntaxKind = k(106);
pub const LITERAL: SyntaxKind = k(107);
pub const PAREN_EXPR: SyntaxKind = k(108);
pub const ROW_EXPR: SyntaxKind = k(109);
pub const ARRAY_EXPR: SyntaxKind = k(110);
/// What follows an expression and acts on it: `[i]`, `[i:j]`, `.field`,
/// `::type`, `COLLATE x`, `AT TIME ZONE z`.
pub const POSTFIX_EXPR: SyntaxKind = k(111);
pub const EXISTS_EXPR: SyntaxKind = k(112);
pub const INTERVAL_EXPR: SyntaxKind = k(113);
pub const STRUCT_EXPR: SyntaxKind = k(114);
pub const LAMBDA: SyntaxKind = k(115);
/// `= ANY (...)`, `> ALL (...)`.
pub const QUANTIFIED: SyntaxKind = k(116);

// Names.
/// One name: a word or a quoted name.
pub const NAME: SyntaxKind = k(130);
/// A possibly qualified name of a table, view, function or type.
pub const OBJECT_NAME: SyntaxKind = k(131);

// Statement parts.
pub const SET_CLAUSE: SyntaxKind = k(140);
pub const ASSIGNMENT: SyntaxKind = k(141);
pub const RETURNING_CLAUSE: SyntaxKind = k(142);
pub const ON_CONFLICT: SyntaxKind = k(143);
pub const USING_CLAUSE: SyntaxKind = k(144);
pub const MERGE_WHEN: SyntaxKind = k(145);
pub const TABLE_ELEMENTS: SyntaxKind = k(146);
pub const COLUMN_DEF: SyntaxKind = k(147);
pub const CONSTRAINT: SyntaxKind = k(148);
/// Words and brackets a statement holds beyond what is parsed in detail.
pub const OPTIONS: SyntaxKind = k(149);
/// A bracketed run of words inside `OPTIONS` or an `OTHER_STMT`.
pub const GROUP: SyntaxKind = k(150);

// Procedural code (T-SQL, PL/SQL, SQL PL, SQLScript, PSQL) and the
// clauses of the dialects that have it.
/// `BEGIN ... END` and its kin (`EXECUTE BLOCK`, `DO BEGIN`), or the end
/// of one begun in an earlier statement.
pub const BLOCK: SyntaxKind = k(180);
/// `IF`, `WHILE`, `LOOP`, `FOR`, `REPEAT`, a `CASE` statement, an
/// exception handler: a condition or header and the statements it runs.
pub const CONTROL_STMT: SyntaxKind = k(181);
/// `DECLARE` and the declarations of a PL/SQL declare section.
pub const DECLARE_STMT: SyntaxKind = k(182);
/// The name a declaration or a routine's parameter binds.
pub const VARIABLE: SyntaxKind = k(183);
/// What ends a batch or block in a client's script: `GO`, a `/` line.
pub const BATCH_SEPARATOR: SyntaxKind = k(184);
/// `TOP n`, `FIRST n SKIP m`: a row limit written after `SELECT`.
pub const TOP_CLAUSE: SyntaxKind = k(185);
/// A statement label (`retry:`, `<<outer>>`).
pub const LABEL: SyntaxKind = k(186);

// Kinds of wave L4's dialects, numbered from 200 so other waves' kinds do
// not collide with them.
/// ClickHouse's `WITH expr AS name`: a value named for the query.
pub const WITH_VALUE: SyntaxKind = k(200);

/// A value written as several tokens with nothing between them, read as
/// one and formatted as written: psycopg's `%(name)s`, DuckDB's `#1`.
pub const GLUED: SyntaxKind = k(220);

/// Whether `kind` is one of the statement kinds above.
pub fn is_statement(kind: SyntaxKind) -> bool {
    (QUERY.0..=OTHER_STMT.0).contains(&kind.0)
        || matches!(kind, BLOCK | CONTROL_STMT | DECLARE_STMT | BATCH_SEPARATOR | LABEL)
}

/// What the SQL tree's kinds mean to folding, selection and the outline.
/// Semantic tokens are worked out by the service itself, as a name's type
/// depends on where it stands.
pub static SQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (SOFT_KEYWORD, TokenType::Keyword),
        (FUNCTION_NAME, TokenType::Function),
        (TYPE_WORD, TokenType::Type),
        (PARAMETER, TokenType::Parameter),
        (OPERATOR, TokenType::Operator),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[
        SyntaxKind::STATEMENT,
        CTE,
        SUBQUERY,
        CASE_EXPR,
        TABLE_ELEMENTS,
        GROUP,
        BLOCK,
        CONTROL_STMT,
    ],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// The node children of `node`, in order.
pub fn nodes(node: &Node) -> impl Iterator<Item = &Node> {
    node.children().iter().filter_map(|child| match child {
        Element::Node(n) => Some(&**n),
        Element::Token(_) => None,
    })
}

/// The first node child of `node` of `kind`.
pub fn child(node: &Node, kind: SyntaxKind) -> Option<&Node> {
    nodes(node).find(|n| n.kind == kind)
}
