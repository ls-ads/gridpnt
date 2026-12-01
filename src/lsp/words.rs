//! Words every language's messages share, so they read the same in each:
//! code in backticks, a count with its noun in the right number, and the
//! title of the quick fix that writes a name instead of a misspelt one.

/// `text` as a code span, for messages and titles.
pub fn code(text: &str) -> String {
    if text.contains('`') {
        format!("`` {text} ``")
    } else {
        format!("`{text}`")
    }
}

/// `n` and its noun, singular for one: "1 argument", "2 arguments".
pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The title of the quick fix that writes `name` in place of a word that
/// is misspelt, or in the wrong case.
pub fn change_to(name: &str) -> String {
    format!("Change to {}", code(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nouns_follow_their_count() {
        assert_eq!(count(1, "argument", "arguments"), "1 argument");
        assert_eq!(count(0, "argument", "arguments"), "0 arguments");
        assert_eq!(count(2, "IRI", "IRIs"), "2 IRIs");
        assert_eq!(change_to("where"), "Change to `where`");
        assert_eq!(change_to("`my label`"), "Change to `` `my label` ``");
    }
}
