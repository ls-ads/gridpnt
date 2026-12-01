//! Names a query binds and uses (Cypher variables, KQL `let` names, the
//! labels and fields a log pipeline names), and what definition,
//! references, highlights and rename answer from them. A language finds
//! the occurrences; everything else is here.

use std::collections::HashMap;
use std::ops::Range;

use crate::lsp::service::{Edit, Highlight, Query};
use crate::lsp::syntax::Node;

use super::kinds::{FIELD, VARIABLE};
use super::support;

/// What a field no occurrence defines is: a name the data has, such as a
/// stream label or a log field.
pub const FROM_DATA: &str = "from the data";

/// The fields (or labels) of a pipeline query, where the parser marks a
/// name the query gives as `VARIABLE` and a name it reads as `FIELD`: each
/// `VARIABLE` binds its name from there on, hiding an earlier binding of
/// the same name, and each `FIELD` uses the latest binding of its name, or
/// else a name the data has (which nothing in the query defines). `start`
/// is where the tree starts in the document; `name_of` unquotes a token.
pub fn pipeline_fields(tree: &Node, start: usize, name_of: impl Fn(&str) -> String) -> Bindings {
    let mut out = Bindings::default();
    let mut latest: HashMap<String, usize> = HashMap::new();
    for token in tree.tokens(start) {
        let kind = token.item.kind;
        if kind != VARIABLE && kind != FIELD {
            continue;
        }
        let name = name_of(&token.item.text);
        let range = token.start..token.start + token.item.len();
        if kind == VARIABLE {
            let symbol = out.bind(&name, "named by the query");
            out.add(range, symbol, true);
            latest.insert(name, symbol);
        } else {
            let symbol = match latest.get(&name) {
                Some(symbol) => *symbol,
                None => {
                    let symbol = out.bind(&name, FROM_DATA);
                    latest.insert(name, symbol);
                    symbol
                }
            };
            out.add(range, symbol, false);
        }
    }
    out
}

/// The pipeline fields of the statement at `at`, in document offsets.
pub fn pipeline_fields_at(q: &Query<'_>, at: usize, name_of: impl Fn(&str) -> String) -> Option<Bindings> {
    let (statement, _) = support::statement_at(q, at, true)?;
    Some(pipeline_fields(&statement.tree, statement.range.start, name_of))
}

/// Rename the pipeline field at `at`: only a name the query itself gives
/// can be renamed, since the data's own names are not the query's to
/// change.
pub fn rename_pipeline_field(
    bindings: &Bindings,
    at: usize,
    new_name: &str,
    spell: impl Fn(&str) -> Result<String, String>,
) -> Result<Vec<Edit>, String> {
    let Some(occurrence) = bindings.at(at) else {
        return Ok(Vec::new());
    };
    if !bindings.defines(occurrence.symbol) {
        let name = &bindings.symbols[occurrence.symbol].name;
        return Err(format!(
            "`{name}` comes from the data, not from this query, so it cannot be renamed here"
        ));
    }
    bindings.rename(at, new_name, spell)
}

/// One place a name is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    /// Where the name is written, quotes included, in document offsets.
    pub range: Range<usize>,
    /// Which binding it is: an index into `Bindings::symbols`.
    pub symbol: usize,
    /// Whether the name is bound here rather than used.
    pub definition: bool,
}

/// What a binding is, for hover and the outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// The name, unquoted.
    pub name: String,
    /// What it is bound to, such as `node (:Person)` or `let`.
    pub detail: String,
    /// The statement it belongs to: names only clash within one.
    pub group: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bindings {
    pub symbols: Vec<Symbol>,
    pub occurrences: Vec<Occurrence>,
}

impl Bindings {
    /// A new binding called `name`; returns its index.
    pub fn bind(&mut self, name: &str, detail: impl Into<String>) -> usize {
        self.symbols.push(Symbol {
            name: name.to_string(),
            detail: detail.into(),
            group: 0,
        });
        self.symbols.len() - 1
    }

    pub fn add(&mut self, range: Range<usize>, symbol: usize, definition: bool) {
        self.occurrences.push(Occurrence {
            range,
            symbol,
            definition,
        });
    }

    /// Whether some occurrence of `symbol` defines it.
    pub fn defines(&self, symbol: usize) -> bool {
        self.occurrences.iter().any(|o| o.symbol == symbol && o.definition)
    }

    /// Move every occurrence by `by` bytes, from statement to document
    /// offsets.
    pub fn shift(&mut self, by: usize) {
        for occurrence in &mut self.occurrences {
            occurrence.range = occurrence.range.start + by..occurrence.range.end + by;
        }
    }

    /// Add another statement's bindings.
    pub fn extend(&mut self, other: Bindings) {
        let base = self.symbols.len();
        let group = self.symbols.iter().map(|s| s.group + 1).max().unwrap_or(0);
        self.symbols
            .extend(other.symbols.into_iter().map(|s| Symbol { group, ..s }));
        self.occurrences
            .extend(other.occurrences.into_iter().map(|o| Occurrence {
                symbol: o.symbol + base,
                ..o
            }));
    }

    /// The occurrence the cursor is on or just after.
    pub fn at(&self, offset: usize) -> Option<&Occurrence> {
        self.occurrences
            .iter()
            .find(|o| o.range.start <= offset && offset < o.range.end)
            .or_else(|| self.occurrences.iter().find(|o| o.range.end == offset))
    }

    /// Every occurrence of the binding at `offset`, in text order.
    fn same(&self, offset: usize) -> Vec<&Occurrence> {
        let Some(symbol) = self.at(offset).map(|o| o.symbol) else {
            return Vec::new();
        };
        let mut found: Vec<&Occurrence> = self.occurrences.iter().filter(|o| o.symbol == symbol).collect();
        found.sort_by_key(|o| o.range.start);
        found
    }

    /// Where the name at `offset` is bound.
    pub fn definition(&self, offset: usize) -> Vec<Range<usize>> {
        self.same(offset)
            .into_iter()
            .filter(|o| o.definition)
            .take(1)
            .map(|o| o.range.clone())
            .collect()
    }

    pub fn references(&self, offset: usize, include_declaration: bool) -> Vec<Range<usize>> {
        self.same(offset)
            .into_iter()
            .filter(|o| include_declaration || !o.definition)
            .map(|o| o.range.clone())
            .collect()
    }

    pub fn highlights(&self, offset: usize) -> Vec<Highlight> {
        self.same(offset)
            .into_iter()
            .map(|o| Highlight {
                range: o.range.clone(),
                write: o.definition,
            })
            .collect()
    }

    /// The symbol of the occurrence at `offset`.
    pub fn symbol_at(&self, offset: usize) -> Option<&Symbol> {
        self.at(offset).map(|o| &self.symbols[o.symbol])
    }

    /// Edits renaming the binding at `offset` to `new_name`, written by
    /// `spell` (which quotes a name the language cannot write bare).
    /// Refused when the name is empty or already names another binding of
    /// the same statement, which the rename would join to this one.
    pub fn rename(
        &self,
        offset: usize,
        new_name: &str,
        spell: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Vec<Edit>, String> {
        let Some(at) = self.at(offset) else {
            return Ok(Vec::new());
        };
        let new_name = new_name.trim();
        if new_name.is_empty() {
            return Err("a name cannot be empty".into());
        }
        let symbol = &self.symbols[at.symbol];
        if symbol.name == new_name {
            return Ok(Vec::new());
        }
        let clash = self
            .symbols
            .iter()
            .enumerate()
            .any(|(i, s)| i != at.symbol && s.name == new_name && s.group == symbol.group);
        if clash {
            return Err(format!("`{new_name}` is already a name in this query"));
        }
        let written = spell(new_name)?;
        Ok(self
            .same(offset)
            .into_iter()
            .map(|o| Edit {
                range: o.range.clone(),
                new_text: written.clone(),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::text::testing::one;

    /// `MATCH (n) WITH n AS m RETURN m, n2`
    fn sample() -> Bindings {
        let mut b = Bindings::default();
        let n = b.bind("n", "node");
        b.add(7..8, n, true);
        b.add(15..16, n, false);
        let m = b.bind("m", "n");
        b.add(20..21, m, true);
        b.add(29..30, m, false);
        let mut later = Bindings::default();
        let other = later.bind("x", "node");
        later.add(100..101, other, true);
        b.extend(later);
        b
    }

    #[test]
    fn every_occurrence_of_one_binding_is_found() {
        let b = sample();
        assert_eq!(b.definition(15), one(7..8));
        assert_eq!(b.references(29, true), [20..21, 29..30]);
        assert_eq!(b.references(29, false), one(29..30));
        let highlights = b.highlights(8);
        assert_eq!(highlights.len(), 2);
        assert!(highlights[0].write && !highlights[1].write);
        assert!(b.definition(3).is_empty());
    }

    #[test]
    fn renames_refuse_a_name_in_use_nearby() {
        let b = sample();
        let quote = |name: &str| Ok(name.to_string());
        let edits = b.rename(7, "person", quote).unwrap();
        assert_eq!(edits.len(), 2);
        assert!(b.rename(7, "m", quote).is_err());
        // `x` is bound in another statement, so `n` may take its name.
        assert_eq!(b.rename(7, "x", quote).unwrap().len(), 2);
        assert!(b.rename(7, " ", quote).is_err());
    }
}
