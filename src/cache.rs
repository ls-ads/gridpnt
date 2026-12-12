//! A copy of the catalog on disk, so the tree appears at once on the next
//! start instead of waiting for the network. (CAT-003, PERF-001)
//!
//! Only names, types, and comments are stored: what the catalog tree
//! shows. Query results are never written to disk.
//!
//! The cache is a convenience. Any problem reading or writing it is
//! ignored and gridpnt carries on by asking the database.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::backend::CatalogNode;
use crate::config;

/// Separates the parts of a catalog path in a cache key. A control
/// character, so it cannot appear in a real name.
const PATH_SEPARATOR: &str = "\u{1f}";

#[derive(Default)]
pub struct CatalogCache {
    /// Where the cache is kept. `None` means nothing is saved.
    file: Option<PathBuf>,
    /// Modification time of `file` when it was last read or written.
    modified: Option<SystemTime>,
    /// Children of each catalog path that has been listed.
    listings: BTreeMap<String, Vec<CatalogNode>>,
}

impl CatalogCache {
    /// Open the cache for the connection called `name`.
    pub fn for_connection(name: &str) -> Self {
        match Self::file_for(name) {
            Some(file) => Self::at(file),
            None => Self::default(),
        }
    }

    /// Where the cache for the connection called `name` is kept.
    pub fn file_for(name: &str) -> Option<PathBuf> {
        // Keep the file name tame whatever the connection is called.
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        config::cache_dir().map(|dir| dir.join(format!("catalog-{safe}.json")))
    }

    /// The cache kept in `file`, not read yet: `reload` reads it, so a
    /// caller can do that on a thread of its own.
    pub fn unread(file: PathBuf) -> Self {
        CatalogCache {
            file: Some(file),
            modified: None,
            listings: BTreeMap::new(),
        }
    }

    /// Open the cache stored in `file`.
    pub fn at(file: PathBuf) -> Self {
        let modified = file_mtime(&file);
        let listings = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        CatalogCache {
            file: Some(file),
            modified,
            listings,
        }
    }

    /// Re-read the cache from disk if another process (such as the TUI) updated it.
    pub fn reload_if_changed(&mut self) {
        let Some(file) = &self.file else { return };
        let current = file_mtime(file);
        if current.is_none() || current == self.modified {
            return;
        }
        self.reload();
    }

    /// Re-read the cache from disk, keeping what is in memory if the file
    /// cannot be read.
    pub fn reload(&mut self) {
        let Some(file) = &self.file else { return };
        let current = file_mtime(file);
        if let Ok(text) = std::fs::read_to_string(file)
            && let Ok(listings) = serde_json::from_str(&text)
        {
            self.listings = listings;
            self.modified = current;
        }
    }

    /// The file the cache is kept in, if it is kept at all.
    pub fn path(&self) -> Option<&std::path::Path> {
        self.file.as_deref()
    }

    pub fn get(&self, path: &[String]) -> Option<Vec<CatalogNode>> {
        self.listings.get(&path.join(PATH_SEPARATOR)).cloned()
    }

    pub fn put(&mut self, path: &[String], nodes: &[CatalogNode]) {
        self.listings.insert(path.join(PATH_SEPARATOR), nodes.to_vec());
        self.save();
    }

    /// Every cached `(parent_path, children)` pair, in sorted key order.
    pub fn entries(&self) -> impl Iterator<Item = (Vec<String>, &[CatalogNode])> {
        self.listings.iter().map(|(key, nodes)| {
            let path = if key.is_empty() {
                Vec::new()
            } else {
                key.split(PATH_SEPARATOR).map(str::to_string).collect()
            };
            (path, nodes.as_slice())
        })
    }

    pub fn is_empty(&self) -> bool {
        self.listings.is_empty()
    }

    /// Why the server's read-only mode was last found not in force on this
    /// connection, kept beside the catalog so `status` can say so without
    /// connecting. (SAFE-004)
    pub fn server_read_only_off(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.read_only_note()?).ok()?;
        Some(text.trim().to_string()).filter(|reason| !reason.is_empty())
    }

    /// Remember whether the server's read-only mode is in force: `Some`
    /// with the reason when it is not, `None` when it is.
    pub fn record_server_read_only_off(&self, reason: Option<&str>) {
        let Some(note) = self.read_only_note() else { return };
        if reason.map(str::trim) == self.server_read_only_off().as_deref() {
            return;
        }
        match reason {
            Some(reason) => {
                if let Some(dir) = note.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&note, reason);
            }
            None => {
                let _ = std::fs::remove_file(&note);
            }
        }
    }

    fn read_only_note(&self) -> Option<PathBuf> {
        Some(self.file.as_ref()?.with_extension("read-only-off"))
    }

    fn save(&mut self) {
        let Some(file) = &self.file else { return };
        let Ok(text) = serde_json::to_string(&self.listings) else {
            return;
        };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Write beside the real file and then rename over it, so a crash
        // part-way through cannot leave a half-written cache.
        let draft = file.with_extension("json.tmp");
        if std::fs::write(&draft, text).is_ok() && std::fs::rename(&draft, file).is_ok() {
            self.modified = file_mtime(file);
        }
    }
}

fn file_mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

#[cfg(test)]
mod tests {
    use super::CatalogCache;

    #[test]
    fn a_refused_read_only_mode_is_remembered_beside_the_catalog() {
        let dir = std::env::temp_dir().join(format!("gridpnt-read-only-note-{}", std::process::id()));
        let cache = CatalogCache::unread(dir.join("catalog-x.json"));
        assert_eq!(cache.server_read_only_off(), None);
        cache.record_server_read_only_off(Some("the server refused it"));
        assert_eq!(cache.server_read_only_off().as_deref(), Some("the server refused it"));
        cache.record_server_read_only_off(None);
        assert_eq!(cache.server_read_only_off(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
