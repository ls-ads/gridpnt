//! The catalog pane: a tree of tables, views, and columns.
//!
//! The tree is stored as the flat list of rows currently visible. Opening a
//! row inserts its children below it; closing removes them. Children are
//! only fetched when a row is opened. (PERF-005)

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::text;
use super::theme::Theme;
use crate::backend::{CatalogNode, NodeKind};
use crate::erd::Scope;

struct Row {
    /// Names from the root down to this row. Its length is the row's depth.
    path: Vec<String>,
    node: CatalogNode,
    open: bool,
}

#[derive(Default)]
pub struct Catalog {
    rows: Vec<Row>,
    cursor: usize,
    /// Index of the first row drawn.
    top: usize,
    /// Rows that fit on screen, remembered from the last draw for paging.
    page: usize,
    /// False until the root has arrived from the backend.
    loaded: bool,
    /// Whether the backend's catalog is a declared schema, whose names may
    /// stay in the audit log; see `Backend::catalog_is_schema`.
    schema: bool,
}

impl Catalog {
    pub fn half_page(&self) -> usize {
        (self.page / 2).max(1)
    }

    pub fn move_by(&mut self, delta: isize) {
        self.move_to(self.cursor.saturating_add_signed(delta));
    }

    pub fn move_to(&mut self, index: usize) {
        self.cursor = index.min(self.rows.len().saturating_sub(1));
    }

    pub fn move_to_end(&mut self) {
        self.move_to(usize::MAX);
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The dotted name of the row under the cursor, such as
    /// `catalog.schema.table`.
    pub fn current_name(&self) -> Option<String> {
        self.rows.get(self.cursor).map(|row| row.path.join("."))
    }

    /// The comment on a catalog/schema/table, or the full type and PK/FK
    /// detail on a column (which may be truncated in a narrow catalog pane).
    pub fn current_comment(&self) -> Option<&str> {
        let node = &self.rows.get(self.cursor)?.node;
        (!node.detail.is_empty()).then_some(node.detail.as_str())
    }

    /// Find the next row whose name matches `pattern`, looking forward or
    /// backward from the cursor and wrapping round. `include_current`
    /// decides whether the row under the cursor may itself be the answer.
    pub fn find(&self, pattern: &str, forward: bool, include_current: bool) -> Option<usize> {
        let count = self.rows.len();
        let first = if include_current { 0 } else { 1 };
        (first..count + first)
            .map(|step| {
                let step = if forward { step } else { count - step % count };
                (self.cursor + step) % count
            })
            .find(|&index| text::matches(&self.rows[index].node.name, pattern))
    }

    /// Prepare the row under the cursor for re-reading from the database:
    /// close it and return its path.
    pub fn refresh_target(&mut self) -> Option<Vec<String>> {
        let row = self.rows.get(self.cursor)?;
        if !row.node.has_children {
            return None;
        }
        if row.open {
            self.close();
        }
        Some(self.rows[self.cursor].path.clone())
    }

    /// Path of the row under the cursor, if it is a table or view.
    pub fn current_relation(&self) -> Option<Vec<String>> {
        let row = self.rows.get(self.cursor)?;
        matches!(row.node.kind, NodeKind::Table | NodeKind::View).then(|| row.path.clone())
    }

    /// What `E` draws for the row under the cursor: the table or view (a
    /// column's own table, on a column), or every table in a schema.
    /// (MODEL-001)
    pub fn erd_scope(&self) -> Option<Scope> {
        let row = self.rows.get(self.cursor)?;
        match row.node.kind {
            NodeKind::Table | NodeKind::View => Some(Scope::Tables(vec![row.path.clone()])),
            NodeKind::Column => Some(Scope::Tables(vec![row.path[..row.path.len() - 1].to_vec()])),
            NodeKind::Schema | NodeKind::Catalog => Some(Scope::Schema(row.path.clone())),
        }
    }

    /// Open the row under the cursor. Returns the path whose children need
    /// fetching, if they are not on screen yet.
    pub fn open(&mut self) -> Option<Vec<String>> {
        let row = self.rows.get(self.cursor)?;
        if !row.node.has_children {
            return None;
        }
        if row.open {
            // Already open: step down onto the first child.
            self.move_by(1);
            return None;
        }
        Some(row.path.clone())
    }

    /// Close the row under the cursor, or jump to its parent if it is
    /// already closed.
    pub fn close(&mut self) {
        let Some(row) = self.rows.get(self.cursor) else { return };
        let depth = row.path.len();

        if row.open {
            let first_child = self.cursor + 1;
            let after_children = self.rows[first_child..]
                .iter()
                .position(|r| r.path.len() <= depth)
                .map_or(self.rows.len(), |n| first_child + n);
            self.rows.drain(first_child..after_children);
            self.rows[self.cursor].open = false;
        } else if depth > 1 {
            let parent = &row.path[..depth - 1];
            if let Some(index) = self.rows[..self.cursor].iter().rposition(|r| r.path == parent) {
                self.cursor = index;
            }
        }
    }

    /// Say whether the backend's catalog is a declared schema.
    pub fn set_schema(&mut self, schema: bool) {
        self.schema = schema;
    }

    /// The names of the rows loaded under `collection` (its fields, and
    /// theirs), or under any top-level row when `None`: the audit log keeps
    /// a JSON key that is one of them. None unless the catalog is a
    /// declared schema: a name read from stored data may be the data.
    /// (AGENT-006)
    pub fn names_under(&self, collection: Option<&str>) -> Vec<String> {
        if !self.schema {
            return Vec::new();
        }
        self.rows
            .iter()
            .filter(|row| {
                let parent = &row.path[..row.path.len().saturating_sub(1)];
                match collection {
                    Some(collection) => parent.iter().any(|name| name == collection),
                    None => !parent.is_empty(),
                }
            })
            .map(|row| row.node.name.clone())
            .collect()
    }

    /// Put freshly fetched children under the row at `parent`.
    /// An empty `parent` means these are the top-level rows.
    pub fn insert_children(&mut self, parent: &[String], nodes: Vec<CatalogNode>) {
        let new_rows = nodes.into_iter().map(|node| {
            let mut path = parent.to_vec();
            path.push(node.name.clone());
            Row {
                path,
                node,
                open: false,
            }
        });

        if parent.is_empty() {
            let fresh: Vec<Row> = new_rows.collect();
            if self.loaded {
                self.replace_top_level(fresh);
            } else {
                self.rows = fresh;
                self.cursor = 0;
                self.loaded = true;
            }
            return;
        }
        // The row may have been closed or removed while the fetch was in
        // flight; if so the children are simply dropped.
        let Some(index) = self.rows.iter().position(|r| r.path == parent) else {
            return;
        };
        if self.rows[index].open {
            return;
        }
        self.rows[index].open = true;
        self.rows.splice(index + 1..index + 1, new_rows);
    }

    /// Put a fresh top level in place of the one shown, keeping what the
    /// person opened under entries that are still there and the cursor on
    /// the same entry, so a listing read again in the background does not
    /// move them about.
    fn replace_top_level(&mut self, fresh: Vec<Row>) {
        let here = self.rows.get(self.cursor).map(|row| row.path.clone());
        let mut old = std::mem::take(&mut self.rows).into_iter().peekable();
        // Each top-level row with the rows opened beneath it.
        let mut kept: std::collections::HashMap<String, Vec<Row>> = std::collections::HashMap::new();
        while let Some(top) = old.next() {
            let mut family = vec![top];
            while let Some(below) = old.next_if(|row| row.path.len() > 1) {
                family.push(below);
            }
            kept.insert(family[0].path[0].clone(), family);
        }
        for row in fresh {
            match kept.remove(&row.path[0]) {
                Some(mut family) => {
                    family[0].node = row.node;
                    self.rows.extend(family);
                }
                None => self.rows.push(row),
            }
        }
        let found = here.and_then(|path| self.rows.iter().position(|row| row.path == path));
        self.cursor = found.unwrap_or(self.cursor).min(self.rows.len().saturating_sub(1));
    }

    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, focused: bool, theme: &Theme) {
        self.page = area.height as usize;
        if self.page == 0 || area.width == 0 {
            return;
        }
        if self.rows.is_empty() {
            let note = if self.loaded { "no tables" } else { "loading…" };
            buf.set_stringn(
                area.x,
                area.y,
                note,
                area.width as usize,
                Style::new().fg(theme.overlay),
            );
            return;
        }

        // Scroll just enough to keep the cursor on screen.
        if self.cursor < self.top {
            self.top = self.cursor;
        } else if self.cursor >= self.top + self.page {
            self.top = self.cursor + 1 - self.page;
        }

        let visible = self.rows.iter().enumerate().skip(self.top).take(self.page);
        for (line, (index, row)) in visible.enumerate() {
            let y = area.y + line as u16;
            let line_area = Rect::new(area.x, y, area.width, 1);

            if index == self.cursor {
                buf.set_style(line_area, theme.cursor_style(focused));
            }

            let marker = match (row.node.has_children, row.open) {
                (true, true) => "▾ ",
                (true, false) => "▸ ",
                (false, _) => "  ",
            };
            let indent = "  ".repeat(row.path.len() - 1);
            let name_style = match row.node.kind {
                NodeKind::Catalog => Style::new().fg(theme.mauve).add_modifier(Modifier::BOLD),
                NodeKind::Schema => Style::new().fg(theme.peach),
                NodeKind::Table => Style::new().fg(theme.blue).add_modifier(Modifier::BOLD),
                NodeKind::View => Style::new().fg(theme.teal).add_modifier(Modifier::BOLD),
                NodeKind::Column => Style::new().fg(theme.text),
            };

            // Each piece is drawn where the previous one ended, clipped to
            // the pane's right edge.
            let name = text::clean(&row.node.name, area.width as usize);
            // Only a column's type sits beside its name. Comments on the
            // rest are long, so the status line shows the selected one.
            let detail = match row.node.kind {
                NodeKind::Column => text::clean(&row.node.detail, area.width as usize),
                _ => String::new(),
            };
            let pieces = [
                (format!("{indent}{marker}"), Style::new().fg(theme.overlay)),
                (name, name_style),
                (format!(" {detail}"), Style::new().fg(theme.overlay)),
            ];
            let mut x = area.x;
            for (piece, style) in pieces {
                let room = area.right().saturating_sub(x) as usize;
                if room == 0 {
                    break;
                }
                (x, _) = buf.set_stringn(x, y, piece, room, style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Catalog;
    use crate::backend::{CatalogNode, NodeKind};

    fn node(name: &str, kind: NodeKind) -> CatalogNode {
        CatalogNode {
            name: name.into(),
            kind,
            detail: String::new(),
            has_children: kind == NodeKind::Table,
        }
    }

    fn tables(names: &[&str]) -> Vec<CatalogNode> {
        names.iter().map(|name| node(name, NodeKind::Table)).collect()
    }

    /// The grid keeps a known field in the audit log only from a schema;
    /// names a document store read from stored data are not (AGENT-006).
    #[test]
    fn names_under_a_collection_count_only_from_a_schema() {
        let mut catalog = Catalog::default();
        catalog.insert_children(&[], tables(&["people"]));
        catalog.insert_children(&["people".to_string()], vec![node("kanar301", NodeKind::Column)]);
        assert!(catalog.names_under(Some("people")).is_empty());
        assert!(catalog.names_under(None).is_empty());
        catalog.set_schema(true);
        assert_eq!(catalog.names_under(Some("people")), ["kanar301"]);
    }

    #[test]
    fn a_top_level_read_again_keeps_what_is_open_and_where_the_cursor_is() {
        let mut catalog = Catalog::default();
        catalog.insert_children(&[], tables(&["a", "b", "c"]));
        catalog.move_by(1);
        catalog.insert_children(&["b".to_string()], vec![node("id", NodeKind::Column)]);
        catalog.move_by(1);
        let here = |catalog: &Catalog| catalog.rows[catalog.cursor].path.clone();
        assert_eq!(here(&catalog), ["b", "id"]);

        // Read again in the background with a new table and one gone.
        catalog.insert_children(&[], tables(&["a", "aa", "b"]));
        let paths: Vec<String> = catalog.rows.iter().map(|row| row.path.join(".")).collect();
        assert_eq!(paths, ["a", "aa", "b", "b.id"]);
        assert_eq!(here(&catalog), ["b", "id"]);
        assert!(catalog.rows[2].open);

        // When the entry under the cursor is gone, the cursor stays in range.
        catalog.insert_children(&[], tables(&["a"]));
        assert_eq!(here(&catalog), ["a"]);
    }
}
