//! RFC 4013 prepares the SHA-256 password using Unicode 3.2. The bundled
//! tables are generated offline. ASCII passwords never need to load them.
use crate::backend::Result;
use std::collections::HashMap;
use std::sync::OnceLock;

// Bit assignments shared with the offline Unicode table generator.
const MAP_TO_NOTHING: u32 = 1;
const NON_ASCII_SPACE: u32 = 2;
const PROHIBITED: u32 = 4;
const RIGHT_TO_LEFT: u32 = 8;
const LEFT_TO_RIGHT: u32 = 16;

const INVALID: &str = "MONGODB_PASSWORD contains characters prohibited by SASLprep";

#[derive(Clone, Copy, Default)]
struct Property {
    flags: u32,
    class: u32,
}
#[derive(Default)]
struct Tables {
    ranges: Vec<(u32, Property)>,
    decompositions: HashMap<u32, Vec<u32>>,
    compositions: HashMap<(u32, u32), u32>,
}

impl Tables {
    fn load() -> Self {
        let mut tables = Self::default();
        for line in include_str!("tables.txt").lines() {
            let mut fields = line.split_ascii_whitespace();
            let kind = fields.next();
            let mut numbers = fields.map(|s| u32::from_str_radix(s, 16).expect("generated Unicode table number"));
            let first = numbers.next().expect("generated Unicode code point");
            match kind {
                Some("R") => tables.ranges.push((
                    first,
                    Property {
                        flags: numbers.next().unwrap(),
                        class: numbers.next().unwrap(),
                    },
                )),
                Some("D") => {
                    tables.decompositions.insert(first, numbers.collect());
                }
                Some("C") => {
                    tables
                        .compositions
                        .insert((first, numbers.next().unwrap()), numbers.next().unwrap());
                }
                _ => unreachable!("generated Unicode record"),
            }
        }
        tables
    }
    fn property(&self, c: u32) -> Property {
        let end = self.ranges.partition_point(|(start, _)| *start <= c);
        self.ranges[end - 1].1
    }
    fn decompose(&self, c: u32, out: &mut Vec<u32>) {
        if (0xac00..0xd7a4).contains(&c) {
            let i = c - 0xac00;
            out.extend([0x1100 + i / 588, 0x1161 + i % 588 / 28]);
            if !i.is_multiple_of(28) {
                out.push(0x11a7 + i % 28);
            }
        } else if let Some(parts) = self.decompositions.get(&c) {
            out.extend(parts);
        } else {
            out.push(c);
        }
    }
    fn compose(&self, a: u32, b: u32) -> Option<u32> {
        if (0x1100..0x1113).contains(&a) && (0x1161..0x1176).contains(&b) {
            return Some(0xac00 + ((a - 0x1100) * 21 + (b - 0x1161)) * 28);
        }
        if (0xac00..0xd7a4).contains(&a) && (a - 0xac00).is_multiple_of(28) && (0x11a8..0x11c3).contains(&b) {
            return Some(a + b - 0x11a7);
        }
        self.compositions.get(&(a, b)).copied()
    }

    fn normalize(&self, input: &str) -> Vec<u32> {
        let mut parts = Vec::new();
        for c in input.chars().map(u32::from) {
            let flags = self.property(c).flags;
            if flags & MAP_TO_NOTHING != 0 {
                continue;
            }
            self.decompose(if flags & NON_ASCII_SPACE != 0 { 32 } else { c }, &mut parts);
        }
        // Order each run of combining marks before composing with its starter.
        for marks in parts.split_mut(|c| self.property(*c).class == 0) {
            marks.sort_by_key(|c| self.property(*c).class);
        }
        let mut out = Vec::new();
        let mut starter: Option<usize> = None;
        let mut last_class = 0;
        for c in parts {
            let class = self.property(c).class;
            if let Some(i) = starter
                && (last_class == 0 || last_class < class)
                && let Some(composed) = self.compose(out[i], c)
            {
                out[i] = composed;
            } else {
                if class == 0 {
                    starter = Some(out.len());
                }
                out.push(c);
                last_class = class;
            }
        }
        out
    }
}

pub(super) fn password(input: &str) -> Result<String> {
    if input.is_ascii() {
        if input.bytes().any(|b| b.is_ascii_control()) {
            return Err(INVALID.into());
        }
        return Ok(input.to_owned());
    }
    static TABLES: OnceLock<Tables> = OnceLock::new();
    let tables = TABLES.get_or_init(Tables::load);
    let normalized = tables.normalize(input);
    let flags = |c: &u32| tables.property(*c).flags;
    if normalized
        .iter()
        .any(|c| flags(c) & (PROHIBITED | NON_ASCII_SPACE) != 0)
    {
        return Err(INVALID.into());
    }
    if normalized.iter().any(|c| flags(c) & RIGHT_TO_LEFT != 0)
        && (normalized.iter().any(|c| flags(c) & LEFT_TO_RIGHT != 0)
            || !normalized.first().is_some_and(|c| flags(c) & RIGHT_TO_LEFT != 0)
            || !normalized.last().is_some_and(|c| flags(c) & RIGHT_TO_LEFT != 0))
    {
        return Err(INVALID.into());
    }
    normalized
        .into_iter()
        .map(|c| char::from_u32(c).ok_or_else(|| INVALID.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::password;
    #[test]
    fn normalizes_passwords_with_the_unicode_version_used_by_scram() {
        for (input, expected) in [
            ("I\u{ad}X", "IX"),
            ("Ⅳ", "IV"),
            ("a\u{a0}b", "a b"),
            ("A\u{30a}", "Å"),
            ("각", "각"),
            ("ا1ب", "ا1ب"),
        ] {
            assert_eq!(password(input).unwrap(), expected);
        }
        for invalid in ["\u{7f}", "aب", "ا1", "\u{1f600}"] {
            assert!(password(invalid).is_err());
        }
    }
}
