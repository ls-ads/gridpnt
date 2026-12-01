//! Open documents, kept in step with the editor. The editor sends only what
//! changed (incremental sync), and each change is applied in order.
//!
//! A document is never changed in place while a request reads it: requests
//! hold an `Arc` of the version they started with, and a change makes a new
//! version.

use std::sync::Arc;

use super::position::{Encoding, LineIndex, Position};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub uri: String,
    /// The editor's language name for it (`sql`, `cypher`, ...).
    pub language_id: String,
    pub version: i64,
    pub text: String,
    pub lines: LineIndex,
}

/// One entry of `contentChanges`: replace `range`, or with no range, the
/// whole text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub range: Option<(Position, Position)>,
    pub text: String,
}

impl Document {
    pub fn new(uri: &str, language_id: &str, version: i64, text: String) -> Self {
        Document {
            uri: uri.to_string(),
            language_id: language_id.to_string(),
            version,
            lines: LineIndex::new(&text),
            text,
        }
    }

    /// Apply the changes of one `didChange`, in order: each range is read
    /// against the text as the previous change left it.
    pub fn apply(&mut self, version: i64, changes: &[Change], encoding: Encoding) {
        for change in changes {
            match change.range {
                None => self.text = change.text.clone(),
                Some((from, to)) => {
                    let start = self.lines.offset(&self.text, from, encoding);
                    let end = self.lines.offset(&self.text, to, encoding).max(start);
                    self.text.replace_range(start..end, &change.text);
                }
            }
            self.lines = LineIndex::new(&self.text);
        }
        self.version = version;
    }

    pub fn offset(&self, position: Position, encoding: Encoding) -> usize {
        self.lines.offset(&self.text, position, encoding)
    }

    pub fn position(&self, offset: usize, encoding: Encoding) -> Position {
        self.lines.position(&self.text, offset, encoding)
    }
}

/// The documents the editor has open, by URI.
#[derive(Debug, Default)]
pub struct Documents {
    open: std::collections::HashMap<String, Arc<Document>>,
}

impl Documents {
    pub fn open(&mut self, document: Document) -> Arc<Document> {
        let document = Arc::new(document);
        self.open.insert(document.uri.clone(), Arc::clone(&document));
        document
    }

    /// Apply a change and return the new version, or `None` for a document
    /// that is not open.
    pub fn change(&mut self, uri: &str, version: i64, changes: &[Change], encoding: Encoding) -> Option<Arc<Document>> {
        let current = self.open.get_mut(uri)?;
        // Copies the text only while a request still reads the old version.
        Arc::make_mut(current).apply(version, changes, encoding);
        Some(Arc::clone(current))
    }

    pub fn close(&mut self, uri: &str) {
        self.open.remove(uri);
    }

    pub fn get(&self, uri: &str) -> Option<Arc<Document>> {
        self.open.get(uri).cloned()
    }

    pub fn all(&self) -> impl Iterator<Item = &Arc<Document>> {
        self.open.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(from: (u32, u32), to: (u32, u32), text: &str) -> Change {
        Change {
            range: Some((
                Position {
                    line: from.0,
                    character: from.1,
                },
                Position {
                    line: to.0,
                    character: to.1,
                },
            )),
            text: text.into(),
        }
    }

    #[test]
    fn incremental_changes_apply_in_order() {
        let mut doc = Document::new("file:///q.sql", "sql", 1, "SELECT a\r\nFROM t".into());
        doc.apply(
            2,
            &[
                // Insert on the second line, then replace across the break.
                change((1, 4), (1, 4), " big"),
                change((0, 7), (1, 0), "b, c\n"),
            ],
            Encoding::Utf16,
        );
        assert_eq!(doc.text, "SELECT b, c\nFROM big t");
        assert_eq!(doc.version, 2);
        assert_eq!(doc.lines.line_count(), 2);
    }

    #[test]
    fn utf16_ranges_land_on_the_right_bytes() {
        let mut doc = Document::new("file:///q.sql", "sql", 1, "SELECT '😀', 'é' x".into());
        // `x` is at UTF-16 column 17 (the emoji counts twice).
        doc.apply(2, &[change((0, 17), (0, 18), "y")], Encoding::Utf16);
        assert_eq!(doc.text, "SELECT '😀', 'é' y");
        let mut same = Document::new("file:///q.sql", "sql", 1, "SELECT '😀', 'é' x".into());
        // In UTF-8 the same character is at byte 20.
        same.apply(2, &[change((0, 20), (0, 21), "y")], Encoding::Utf8);
        assert_eq!(same.text, doc.text);
    }

    #[test]
    fn a_change_without_a_range_replaces_everything() {
        let mut doc = Document::new("file:///q.sql", "sql", 1, "SELECT 1".into());
        doc.apply(
            2,
            &[Change {
                range: None,
                text: "SELECT 2".into(),
            }],
            Encoding::Utf16,
        );
        assert_eq!(doc.text, "SELECT 2");
    }

    #[test]
    fn requests_keep_the_version_they_started_with() {
        let mut documents = Documents::default();
        let first = documents.open(Document::new("file:///q.sql", "sql", 1, "a".into()));
        let second = documents.change("file:///q.sql", 2, &[change((0, 1), (0, 1), "b")], Encoding::Utf16);
        assert_eq!(first.text, "a");
        assert_eq!(second.unwrap().text, "ab");
    }
}
