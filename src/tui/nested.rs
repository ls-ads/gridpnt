//! Lays out a nested value one element to a line, for the whole-cell
//! view. (GRID-002)
//!
//! Databases hand nested values over as text: JSON objects and arrays, and
//! the struct and list literals DuckDB, ClickHouse and Spark write, such
//! as `{'name': Ada, 'tags': [x, y]}`. Both read the same way, so one
//! layout serves: a line break after each opening bracket and comma, and
//! indentation by depth. Quoted text is copied as it is.

/// Spaces per level of nesting.
const INDENT: usize = 2;

/// `value` laid out, if it is one nested value from its first character
/// to its last; `None` for anything else, which is shown as it is.
pub fn lay_out(value: &str) -> Option<String> {
    let value = value.trim();
    if !is_one_nested_value(value) {
        return None;
    }
    // JSON keeps its key order and number spelling this way, which
    // re-serialising it would not.
    let is_json = serde_json::from_str::<serde_json::Value>(value).is_ok();
    Some(indent(value, is_json))
}

fn closer(open: char) -> Option<char> {
    match open {
        '{' => Some('}'),
        '[' => Some(']'),
        _ => None,
    }
}

/// Whether `value` opens with `{` or `[`, closes with its partner at the
/// very end and nowhere before, and has every quote closed. `[a] and [b]`
/// and `[WIP] fix it` are not.
fn is_one_nested_value(value: &str) -> bool {
    let Some(first) = value.chars().next() else {
        return false;
    };
    if closer(first).is_none() {
        return false;
    }
    let mut open: Vec<char> = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = value.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '{' | '[' => open.push(c),
            '}' | ']' => {
                if open.pop().and_then(closer) != Some(c) {
                    return false;
                }
                // The outermost bracket closes only at the end.
                if open.is_empty() && at + c.len_utf8() != value.len() {
                    return false;
                }
            }
            _ => {}
        }
        if open.is_empty() && chars.peek().is_some() {
            return false;
        }
    }
    open.is_empty() && quote.is_none()
}

/// Break lines after `{`, `[` and `,`, and before `}` and `]`, indenting by
/// depth. Empty brackets stay together. In JSON a colon is followed by one
/// space.
fn indent(value: &str, is_json: bool) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len() * 2);
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let newline = |out: &mut String, depth: usize| {
        out.truncate(out.trim_end_matches(' ').len());
        out.push('\n');
        out.push_str(&" ".repeat(depth * INDENT));
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if let Some(q) = quote {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                let next = chars[i..].iter().position(|c| !c.is_whitespace()).map(|n| i + n);
                if let Some(n) = next
                    && Some(chars[n]) == closer(c)
                {
                    // `{}` and `[]` stay on one line.
                    out.push(chars[n]);
                    i = n + 1;
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                newline(&mut out, depth);
            }
            ':' if is_json => out.push_str(": "),
            // Spaces between elements give way to the layout's own.
            c if c.is_whitespace() => {
                if !out.ends_with(['\n', ' ']) {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::lay_out;

    #[test]
    fn quoted_brackets_and_commas_are_left_alone() {
        assert_eq!(
            lay_out(r#"{"a": "[1, {2}]"}"#).as_deref(),
            Some("{\n  \"a\": \"[1, {2}]\"\n}")
        );
        assert_eq!(
            lay_out(r#"["say \"hi, there\""]"#).as_deref(),
            Some("[\n  \"say \\\"hi, there\\\"\"\n]")
        );
    }

    #[test]
    fn mismatched_brackets_are_not_nested_values() {
        assert_eq!(lay_out("{a]"), None);
        assert_eq!(lay_out("[a}"), None);
        assert_eq!(lay_out(""), None);
        assert_eq!(lay_out("{} {}"), None);
    }
}
