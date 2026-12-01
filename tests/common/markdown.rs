//! Just enough Markdown reading for tests/docs.rs: the prose outside code,
//! its links and images, heading anchors as GitHub makes them, table
//! separator rows and HTML tags. It has a file of its own so that the checks
//! in tests/docs.rs read without the parsing in between.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The lines outside fenced code blocks, with their line numbers.
pub fn prose_lines(text: &str) -> Vec<(usize, &str)> {
    let mut fence: Option<(char, usize)> = None;
    let mut lines = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~');
        let run = marker.map_or(0, |m| trimmed.chars().take_while(|c| *c == m).count());
        match (fence, marker) {
            (None, Some(m)) if run >= 3 => fence = Some((m, run)),
            (Some((m, length)), Some(c)) if c == m && run >= length && trimmed[run..].trim().is_empty() => fence = None,
            (None, _) => lines.push((index + 1, line)),
            (Some(_), _) => {}
        }
    }
    lines
}

/// The paragraphs outside fenced code, each with the number of its first
/// line, and with code spans blanked out, so that nothing quoted as code is
/// read as Markdown.
pub fn prose_blocks(text: &str) -> Vec<(usize, String)> {
    let mut blocks: Vec<(usize, String)> = Vec::new();
    // Whether the previous line belongs to the last block: a blank line or
    // a code block in between ends it.
    let mut open = false;
    let mut previous = 0;
    for (number, line) in prose_lines(text) {
        let blank = line.trim().is_empty();
        match blocks.last_mut() {
            Some((_, block)) if open && !blank && number == previous + 1 => {
                block.push('\n');
                block.push_str(line);
            }
            _ if !blank => blocks.push((number, line.to_string())),
            _ => {}
        }
        open = !blank;
        previous = number;
    }
    blocks
        .into_iter()
        .map(|(number, block)| (number, code_spans(&block, |_| String::from(" "))))
        .collect()
}

/// `text` with each code span replaced by what `replace` makes of its
/// content. A run of backticks with no matching run is left as it is.
fn code_spans(text: &str, replace: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        out.push_str(&rest[..start]);
        let run = rest[start..].bytes().take_while(|b| *b == b'`').count();
        let after = &rest[start + run..];
        match closing_run(after, run) {
            Some(end) => {
                out.push_str(&replace(&after[..end]));
                rest = &after[end + run..];
            }
            None => {
                out.push_str(&rest[start..start + run]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Where a run of exactly `length` backticks starts in `text`.
fn closing_run(text: &str, length: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'`' {
            let run = bytes[at..].iter().take_while(|b| **b == b'`').count();
            if run == length {
                return Some(at);
            }
            at += run;
        } else {
            at += 1;
        }
    }
    None
}

/// For the `[` at `open`, the index of its `]` and of the `)` that ends the
/// link destination after it, when `[...](...)` is a link.
fn link_at(chars: &[char], open: usize) -> Option<(usize, usize)> {
    let escaped = |at: usize| at > 0 && chars[at - 1] == '\\';
    let mut depth = 0usize;
    let mut close = None;
    for (at, c) in chars.iter().enumerate().skip(open) {
        match c {
            '[' if !escaped(at) => depth += 1,
            ']' if !escaped(at) => {
                depth -= 1;
                if depth == 0 {
                    close = Some(at);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0usize;
    for (at, c) in chars.iter().enumerate().skip(close + 1) {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((close, at));
                }
            }
            '\n' => return None,
            _ => {}
        }
    }
    None
}

/// One link or image in a Markdown file.
pub struct Link {
    pub line: usize,
    pub target: String,
    pub image: bool,
}

/// Every link, image and link reference definition outside code.
pub fn links_in(text: &str) -> Vec<Link> {
    let mut links = Vec::new();
    for (first_line, block) in prose_blocks(text) {
        let chars: Vec<char> = block.chars().collect();
        for (at, c) in chars.iter().enumerate() {
            if *c != '[' || (at > 0 && chars[at - 1] == '\\') {
                continue;
            }
            if let Some((close, end)) = link_at(&chars, at) {
                let destination: String = chars[close + 2..end].iter().collect();
                let line = first_line + chars[..at].iter().filter(|c| **c == '\n').count();
                let image = at > 0 && chars[at - 1] == '!';
                links.push(Link {
                    line,
                    target: destination_target(&destination),
                    image,
                });
            }
        }
        // `[name]: target` on a line of its own defines a link reference.
        for (offset, line) in block.lines().enumerate() {
            let rest = line.trim_start();
            if line.len() - rest.len() > 3 || !rest.starts_with('[') {
                continue;
            }
            if let Some(close) = rest.find("]:")
                && let Some(target) = rest[close + 2..].split_whitespace().next()
            {
                links.push(Link {
                    line: first_line + offset,
                    target: destination_target(target),
                    image: false,
                });
            }
        }
    }
    links
}

/// A link destination without its optional title or angle brackets.
fn destination_target(destination: &str) -> String {
    let destination = destination.trim();
    match destination.strip_prefix('<') {
        Some(rest) => rest.split('>').next().unwrap_or_default().to_string(),
        None => destination.split_whitespace().next().unwrap_or_default().to_string(),
    }
}

/// Whether a link leaves the repository: a URL with a scheme, or `//host`.
pub fn is_external(target: &str) -> bool {
    let scheme = target.split(':').next().unwrap_or_default();
    target.starts_with("//")
        || (target.contains(':')
            && scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)))
}

/// `%20` and the like, decoded.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where a relative link from `file` leads, and its anchor if it has one.
/// A link may not leave `root`, the repository.
pub fn resolve(root: &Path, file: &Path, target: &str) -> Result<(PathBuf, Option<String>), String> {
    let (path, anchor) = match target.split_once('#') {
        Some((path, anchor)) => (path, Some(percent_decoded(anchor))),
        None => (target, None),
    };
    if path.is_empty() {
        return Ok((file.to_path_buf(), anchor));
    }
    let mut resolved = PathBuf::new();
    for part in file.parent().unwrap().join(percent_decoded(path)).components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    if !resolved.starts_with(root) {
        return Err(format!("`{target}` points outside the repository"));
    }
    Ok((resolved, anchor))
}

/// The anchors GitHub gives a page's headings: the heading's text in lower
/// case, punctuation dropped and spaces made hyphens, with `-1`, `-2` and so
/// on after a repeat.
pub fn anchors(text: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    for (_, line) in prose_lines(text) {
        let Some(heading) = heading_text(line) else { continue };
        let base: String = heading
            .trim()
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                ' ' => Some('-'),
                c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
                _ => None,
            })
            .collect();
        let mut anchor = base.clone();
        let mut repeat = 0;
        while anchors.contains(&anchor) {
            repeat += 1;
            anchor = format!("{base}-{repeat}");
        }
        anchors.insert(anchor);
    }
    anchors
}

/// The text of an ATX heading (`## Title`), as it reads once rendered.
fn heading_text(line: &str) -> Option<String> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let level = rest.bytes().take_while(|b| *b == b'#').count();
    let rest = &rest[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let mut text = rest.trim();
    let without_closing = text.trim_end_matches('#');
    if without_closing.is_empty() || without_closing.ends_with([' ', '\t']) {
        text = without_closing.trim_end();
    }
    Some(rendered_text(text))
}

/// Characters that mean something in inline Markdown, each with a stand-in
/// used while it sits inside a code span, where it means nothing.
const MARKUP: [(char, char); 5] = [
    ('*', '\u{e000}'),
    ('_', '\u{e001}'),
    ('[', '\u{e002}'),
    (']', '\u{e003}'),
    ('\\', '\u{e004}'),
];

/// Inline Markdown as the text it renders to: code spans keep their content,
/// links and images their text, and emphasis loses its markers.
fn rendered_text(markdown: &str) -> String {
    let swap = |c: char, from: fn(&(char, char)) -> char, to: fn(&(char, char)) -> char| {
        MARKUP.iter().find(|pair| from(pair) == c).map_or(c, to)
    };
    let markdown = code_spans(markdown, |code| {
        code.chars().map(|c| swap(c, |pair| pair.0, |pair| pair.1)).collect()
    });
    let chars: Vec<char> = markdown.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let word = |at: Option<usize>| at.and_then(|at| chars.get(at)).is_some_and(|c| c.is_alphanumeric());
        match c {
            '\\' if chars.get(at + 1).is_some_and(|next| next.is_ascii_punctuation()) => {
                out.push(chars[at + 1]);
                at += 2;
                continue;
            }
            '[' => {
                if let Some((close, end)) = link_at(&chars, at) {
                    out.push_str(&rendered_text(&chars[at + 1..close].iter().collect::<String>()));
                    at = end + 1;
                    continue;
                }
                out.push(c);
            }
            '!' if chars.get(at + 1) == Some(&'[') => {}
            '*' => {}
            // An underscore inside a word is just an underscore.
            '_' if !(word(at.checked_sub(1)) && word(Some(at + 1))) => {}
            _ => out.push(c),
        }
        at += 1;
    }
    // Put back what the code spans held.
    out.chars().map(|c| swap(c, |pair| pair.1, |pair| pair.0)).collect()
}

/// A table's separator row, such as `|---|---|`.
pub fn is_table_separator(line: &str) -> bool {
    let line = line.trim();
    line.contains('|') && line.contains('-') && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// The HTML tags in a block of Markdown whose code is already blanked out.
/// `<https://...>` and `<name@example.com>` are Markdown links, not HTML.
pub fn html_tags(block: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = block.chars().collect();
    let mut tags = Vec::new();
    for (at, c) in chars.iter().enumerate() {
        let starts = chars
            .get(at + 1)
            .is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'));
        if *c != '<' || !starts || (at > 0 && chars[at - 1] == '\\') {
            continue;
        }
        let inner: String = chars[at + 1..]
            .iter()
            .take_while(|c| !matches!(c, '>' | '\n'))
            .collect();
        if chars.get(at + 1 + inner.chars().count()) != Some(&'>') {
            continue;
        }
        let autolink = !inner.contains(' ') && (is_external(&inner) || inner.contains('@'));
        if !autolink {
            let line = chars[..at].iter().filter(|c| **c == '\n').count();
            tags.push((line, format!("<{inner}>")));
        }
    }
    tags
}
