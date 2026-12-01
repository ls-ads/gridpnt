//! What the text languages know about their functions, commands and
//! operators, written once as tables of `Doc`, and turned here into
//! completion items, hover cards, signature help and parameter hints.
//! (EDIT-005, EDIT-008)

use crate::lsp::complete::match_rank;
use crate::lsp::service::{Completion, CompletionKind, SignatureHelp, SignatureInfo};

/// One function, command, operator or clause of a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Doc {
    pub name: &'static str,
    /// Each parameter as people read it: `value`, `[digits]` when it may be
    /// left out, `value...` when it may repeat (once or more) and
    /// `[value...]` when it may repeat or be left out.
    pub params: &'static [&'static str],
    /// What it gives back, when that is worth saying.
    pub returns: &'static str,
    pub summary: &'static str,
}

/// A table entry, kept short to write.
pub const fn doc(
    name: &'static str,
    params: &'static [&'static str],
    returns: &'static str,
    summary: &'static str,
) -> Doc {
    Doc {
        name,
        params,
        returns,
        summary,
    }
}

impl Doc {
    /// `name(a, [b]) → returns`.
    pub fn signature(&self) -> String {
        let mut out = format!("{}({})", self.name, self.params.join(", "));
        if !self.returns.is_empty() {
            out.push_str(" → ");
            out.push_str(self.returns);
        }
        out
    }

    /// The fewest arguments a call may have.
    pub fn min_args(&self) -> usize {
        self.params.iter().filter(|p| !p.starts_with('[')).count()
    }

    /// The most arguments a call may have, or `None` when one repeats.
    pub fn max_args(&self) -> Option<usize> {
        if self.params.iter().any(|p| p.contains("...")) {
            None
        } else {
            Some(self.params.len())
        }
    }

    /// The bare name of parameter `i`, for hints: `[digits]` is `digits`.
    pub fn param_name(&self, i: usize) -> Option<&'static str> {
        let param = self.params.get(i).or_else(|| {
            // A repeated last parameter names every argument after it.
            self.params.last().filter(|p| p.contains("..."))
        })?;
        let bare = param
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches("...");
        let bare = bare.split([':', ' ', '=']).next().unwrap_or(bare);
        (!bare.is_empty()).then_some(bare)
    }

    /// The hover card: the signature in a code block, then the summary.
    pub fn card(&self, fence: &str) -> String {
        format!("```{fence}\n{}\n```\n\n{}", self.signature(), self.summary)
    }

    /// The card for a command or clause, whose parameters are its syntax.
    pub fn syntax_card(&self, fence: &str) -> String {
        format!("```{fence}\n{}\n```\n\n{}", self.syntax(), self.summary)
    }

    /// A command's syntax: its name and its parameters, space separated.
    pub fn syntax(&self) -> String {
        if self.params.is_empty() {
            self.name.to_string()
        } else {
            format!("{} {}", self.name, self.params.join(" "))
        }
    }
}

/// The entry called `name`, compared without regard to case when
/// `any_case`.
pub fn find<'a>(docs: &'a [Doc], name: &str, any_case: bool) -> Option<&'a Doc> {
    docs.iter().find(|d| {
        if any_case {
            d.name.eq_ignore_ascii_case(name)
        } else {
            d.name == name
        }
    })
}

/// Completion items for the entries matching `prefix`, ranked after
/// `rank_offset` places, so a language can put catalog names first.
pub fn completions(docs: &[Doc], prefix: &str, kind: CompletionKind, rank_offset: u8) -> Vec<Completion> {
    docs.iter()
        .filter_map(|d| {
            match_rank(d.name, prefix).map(|rank| Completion {
                label: d.name.to_string(),
                kind,
                detail: if kind == CompletionKind::Function {
                    d.signature()
                } else {
                    first_sentence(d.summary)
                },
                filter_text: None,
                rank: rank + rank_offset,
                snippet: None,
            })
        })
        .collect()
}

/// Keywords as completion items.
pub fn keywords(words: &[&str], prefix: &str, rank_offset: u8) -> Vec<Completion> {
    words
        .iter()
        .filter_map(|w| {
            match_rank(w, prefix).map(|rank| Completion {
                label: (*w).to_string(),
                kind: CompletionKind::Keyword,
                detail: "keyword".into(),
                filter_text: None,
                rank: rank + rank_offset,
                snippet: None,
            })
        })
        .collect()
}

/// Signature help for a call of `doc` with the cursor in argument
/// `argument` (counting from 0).
pub fn signature_help(doc: &Doc, argument: usize) -> SignatureHelp {
    let last = doc.params.len().saturating_sub(1);
    let repeats = doc.params.last().is_some_and(|p| p.contains("..."));
    let active = if argument > last && repeats { last } else { argument };
    SignatureHelp {
        signatures: vec![SignatureInfo {
            label: doc.signature(),
            documentation: doc.summary.to_string(),
            parameters: doc.params.iter().map(|p| (*p).to_string()).collect(),
        }],
        active_signature: 0,
        active_parameter: active,
    }
}

/// The first sentence of `text`, for a completion item's detail.
pub fn first_sentence(text: &str) -> String {
    let end = text.find(". ").map_or(text.len(), |at| at + 1);
    text[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUND: Doc = doc("round", &["number", "[digits]"], "number", "Rounds. Then more.");
    const CONCAT: Doc = doc("concat", &["text..."], "string", "Joins.");

    #[test]
    fn signatures_counts_and_names() {
        assert_eq!(ROUND.signature(), "round(number, [digits]) → number");
        assert_eq!((ROUND.min_args(), ROUND.max_args()), (1, Some(2)));
        assert_eq!((CONCAT.min_args(), CONCAT.max_args()), (1, None));
        assert_eq!(ROUND.param_name(1), Some("digits"));
        assert_eq!(CONCAT.param_name(3), Some("text"));
        assert_eq!(first_sentence(ROUND.summary), "Rounds.");
    }

    #[test]
    fn a_repeated_parameter_stays_active() {
        assert_eq!(signature_help(&CONCAT, 4).active_parameter, 0);
        assert_eq!(signature_help(&ROUND, 1).active_parameter, 1);
    }
}
