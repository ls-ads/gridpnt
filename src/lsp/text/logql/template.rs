//! The labels a `line_format` or `label_format` template reads. Loki writes
//! templates in Go's template language, where `{{.code}}` is the label
//! `code` (and so is `{{ $.code }}`, inside a `range` or `with`).

use std::ops::Range;

/// Each label the template `token` (a LogQL string as written, quotes
/// and all) reads: its name, and where the name stands from the token's
/// start. Only the parts between `{{` and `}}` are read, and strings
/// inside them are skipped.
pub fn references(token: &str) -> Vec<(String, Range<usize>)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(open) = token[from..].find("{{").map(|at| from + at) {
        let body = open + 2;
        let Some(close) = token[body..].find("}}").map(|at| body + at) else {
            break;
        };
        action(token, body..close, &mut out);
        from = close + 2;
    }
    out
}

/// The label names in one action, `{{ ... }}`'s inside.
fn action(text: &str, range: Range<usize>, out: &mut Vec<(String, Range<usize>)>) {
    let b = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = range.start;
    while i < range.end {
        let c = b[i];
        if let Some(open) = quote {
            if c == open {
                quote = None;
            }
            i += 1;
            continue;
        }
        if matches!(c, b'"' | b'`' | b'\'') {
            quote = Some(c);
            i += 1;
            continue;
        }
        let starts_name = |at: usize| at < range.end && (b[at].is_ascii_alphabetic() || b[at] == b'_');
        if c == b'.' && starts_name(i + 1) {
            let mut end = i + 1;
            while end < range.end && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
                end += 1;
            }
            // `.a.b` and `f(x).b` read a part of a value, not a label.
            let after_value =
                i > range.start && (b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b')' | b']'));
            if !after_value {
                out.push((text[i + 1..end].to_string(), i + 1..end));
            }
            i = end;
            continue;
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(token: &str) -> Vec<String> {
        references(token).into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn labels_are_read_from_actions_only() {
        assert_eq!(names(r#""{{.code}}: {{ .msg | ToUpper }}""#), ["code", "msg"]);
        assert_eq!(names(r#""{{ if eq .status \"500\" }}error{{ end }}""#), ["status"]);
        assert_eq!(names(r#""a.b {{ $.app }} {{ .a.b }} {{ 1.5 }}""#), ["app", "a"]);
        assert!(names(r#""no actions .here""#).is_empty());
        let token = r#""{{.code}}""#;
        let (_, range) = &references(token)[0];
        assert_eq!(&token[range.clone()], "code");
    }
}
