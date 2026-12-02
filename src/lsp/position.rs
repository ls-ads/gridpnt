//! Positions. The editor names a place by line and character; gridpnt
//! works in byte offsets into the document's text, and only this module
//! converts between the two.
//!
//! LSP ends a line at `\n`, `\r\n` or a lone `\r`, and counts characters in
//! UTF-16 code units unless both sides agree on UTF-8 when the session
//! starts (`positionEncoding`, LSP 3.17).

/// How characters on a line are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    Utf8,
    /// The LSP default, used whenever the client does not offer UTF-8.
    #[default]
    Utf16,
}

impl Encoding {
    /// UTF-8 when the client offers it, since that is what the text is
    /// stored in; UTF-16 otherwise.
    pub fn negotiate<'a>(offered: impl IntoIterator<Item = &'a str>) -> Encoding {
        if offered.into_iter().any(|name| name == "utf-8") {
            Encoding::Utf8
        } else {
            Encoding::Utf16
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16 => "utf-16",
        }
    }

    fn width(self, c: char) -> u32 {
        match self {
            Encoding::Utf8 => c.len_utf8() as u32,
            Encoding::Utf16 => c.len_utf16() as u32,
        }
    }

    /// How long `text` is in this encoding's units, as LSP counts the
    /// offsets of a parameter in its signature's label.
    pub fn units(self, text: &str) -> u32 {
        text.chars().map(|c| self.width(c)).sum()
    }
}

/// A place in a document as LSP writes it: zero-based line and character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

/// Where each line of a text starts, so a position converts without
/// reading the text from the top.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut starts = vec![0];
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => starts.push(i + 1),
                // `\r\n` is one line break; a lone `\r` is one too.
                b'\r' if bytes.get(i + 1) != Some(&b'\n') => starts.push(i + 1),
                _ => {}
            }
            i += 1;
        }
        LineIndex { starts }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// The line holding byte `offset`.
    pub fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|&start| start <= offset).saturating_sub(1)
    }

    /// Where `line` starts; the end of the text past the last line.
    pub fn line_start(&self, line: usize, text: &str) -> usize {
        self.starts.get(line).copied().unwrap_or(text.len())
    }

    /// Where `line` ends, before its line break.
    pub fn line_end(&self, line: usize, text: &str) -> usize {
        let Some(&next) = self.starts.get(line + 1) else {
            return text.len();
        };
        let bytes = text.as_bytes();
        if next >= 2 && bytes[next - 2] == b'\r' && bytes[next - 1] == b'\n' {
            next - 2
        } else {
            next - 1
        }
    }

    /// The byte offset of `position`. A character past the end of its line
    /// means the end of the line, and a line past the end of the text means
    /// the end of the text, as LSP asks. A position inside a character
    /// (half of a surrogate pair) moves to the next character.
    pub fn offset(&self, text: &str, position: Position, encoding: Encoding) -> usize {
        let line = position.line as usize;
        if line >= self.starts.len() {
            return text.len();
        }
        let start = self.starts[line];
        let end = self.line_end(line, text);
        let body = &text[start..end];
        if body.is_ascii() {
            return start + (position.character as usize).min(body.len());
        }
        let mut counted = 0u32;
        for (at, c) in body.char_indices() {
            if counted >= position.character {
                return start + at;
            }
            counted += encoding.width(c);
        }
        end
    }

    /// The position of byte `offset` (clamped to the text, and moved back
    /// to the start of the character it falls inside).
    pub fn position(&self, text: &str, offset: usize, encoding: Encoding) -> Position {
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.line_of(offset);
        let start = self.starts[line];
        let before = &text[start..offset];
        let character = if before.is_ascii() {
            before.len() as u32
        } else {
            before.chars().map(|c| encoding.width(c)).sum()
        };
        Position {
            line: line as u32,
            character,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    #[test]
    fn lines_end_at_lf_crlf_and_a_lone_cr() {
        let text = "a\nb\r\nc\rd";
        let index = LineIndex::new(text);
        assert_eq!(index.line_count(), 4);
        assert_eq!(index.offset(text, pos(1, 0), Encoding::Utf16), 2);
        assert_eq!(index.offset(text, pos(2, 0), Encoding::Utf16), 5);
        assert_eq!(index.offset(text, pos(3, 0), Encoding::Utf16), 7);
        // A character past the end of a line stops before its break.
        assert_eq!(index.offset(text, pos(1, 9), Encoding::Utf16), 3);
        assert_eq!(index.position(text, 5, Encoding::Utf16), pos(2, 0));
        // The `\n` of `\r\n` still belongs to line 1.
        assert_eq!(index.position(text, 4, Encoding::Utf16), pos(1, 2));
    }

    #[test]
    fn utf16_and_utf8_count_non_ascii_and_astral_characters() {
        // `é` is 2 bytes and 1 UTF-16 unit; `😀` is 4 bytes and 2 units.
        let text = "é😀x";
        let index = LineIndex::new(text);
        assert_eq!(index.offset(text, pos(0, 1), Encoding::Utf16), 2);
        assert_eq!(index.offset(text, pos(0, 3), Encoding::Utf16), 6);
        assert_eq!(index.offset(text, pos(0, 6), Encoding::Utf8), 6);
        assert_eq!(index.position(text, 6, Encoding::Utf16), pos(0, 3));
        assert_eq!(index.position(text, 6, Encoding::Utf8), pos(0, 6));
        // Half a surrogate pair moves to the next character.
        assert_eq!(index.offset(text, pos(0, 2), Encoding::Utf16), 6);
        // An offset inside a character moves back to its start.
        assert_eq!(index.position(text, 3, Encoding::Utf16), pos(0, 1));
    }

    #[test]
    fn positions_past_the_end_clamp_to_the_end() {
        let text = "ab\n";
        let index = LineIndex::new(text);
        assert_eq!(index.offset(text, pos(7, 0), Encoding::Utf16), 3);
        assert_eq!(index.position(text, 99, Encoding::Utf16), pos(1, 0));
    }

    #[test]
    fn utf8_is_chosen_only_when_offered() {
        assert_eq!(Encoding::negotiate(["utf-16", "utf-8"]), Encoding::Utf8);
        assert_eq!(Encoding::negotiate(["utf-32", "utf-16"]), Encoding::Utf16);
        assert_eq!(Encoding::negotiate([]), Encoding::Utf16);
    }
}
