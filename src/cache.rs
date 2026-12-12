//! A copy of the catalog on disk, so the tree appears at once on the next
//! start instead of waiting for the network, or for a large local file to
//! be read. (CAT-003, PERF-001)
//!
//! Only names and types are stored. A comment is text a person wrote, so
//! it is never written to disk: the grid shows comments from the live
//! listing, and a copy read back from disk has none, whoever wrote it.
//! Query results are never written either. On Linux and macOS the file is
//! readable by its owner only; on Windows it lives in the person's Local
//! AppData folder and takes that folder's permissions.
//!
//! A local file's catalog carries a stamp of the file (see
//! `Backend::catalog_stamp`). The copy is used only while the stamp still
//! matches; any difference means the file is listed afresh, never that an
//! old listing is shown as current.
//!
//! The cache is a convenience. Any problem reading or writing it is
//! ignored and gridpnt carries on by asking the database.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::backend::{CatalogNode, NodeKind};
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
    /// For a local file, the stamp the file had when `listings` were read.
    stamp: Option<String>,
}

/// The cache as written to disk.
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    stamp: Option<String>,
    listings: BTreeMap<String, Vec<CatalogNode>>,
}

/// Read a cache file's text: the current form, or the bare listings that
/// gridpnt wrote before stamps existed. Any comment in it is dropped, so a
/// file written before comments were left out, or planted, gives none.
fn parse(text: &str) -> Option<Stored> {
    let mut stored = serde_json::from_str::<Stored>(text).ok().or_else(|| {
        serde_json::from_str(text)
            .ok()
            .map(|listings| Stored { stamp: None, listings })
    })?;
    for nodes in stored.listings.values_mut() {
        *nodes = names_and_types(nodes);
    }
    Some(stored)
}

/// `nodes` with every comment taken out: a column keeps its type and
/// marks, and anything else keeps no detail, since its detail is its
/// comment. (CAT-001)
fn names_and_types(nodes: &[CatalogNode]) -> Vec<CatalogNode> {
    nodes
        .iter()
        .map(|node| CatalogNode {
            detail: match node.kind {
                NodeKind::Column => crate::backend::without_comment(&node.detail).to_string(),
                _ => String::new(),
            },
            ..node.clone()
        })
        .collect()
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
            stamp: None,
        }
    }

    /// Open the cache stored in `file`.
    pub fn at(file: PathBuf) -> Self {
        let modified = file_mtime(&file);
        let stored = std::fs::read_to_string(&file).ok().and_then(|text| parse(&text));
        let (stamp, listings) = stored.map(|s| (s.stamp, s.listings)).unwrap_or_default();
        CatalogCache {
            file: Some(file),
            modified,
            listings,
            stamp,
        }
    }

    /// Hold the cache to a local file's current stamp: if the listings were
    /// read from the file as it was before, they are forgotten, so the next
    /// listing comes from the file. Call before every read of the cache.
    /// `None` (a server's catalog) changes nothing.
    pub fn hold_to(&mut self, stamp: Option<&str>) {
        let Some(stamp) = stamp else { return };
        if self.stamp.as_deref() != Some(stamp) {
            self.listings.clear();
            self.stamp = Some(stamp.to_string());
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
            && let Some(stored) = parse(&text)
        {
            self.listings = stored.listings;
            self.stamp = stored.stamp;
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

    /// Whether `path` may be in the catalog as listed: false once a
    /// remembered listing on the way down lacks the next part of it. A
    /// connection with pins lists only what they name, so a path under
    /// something unpinned is neither remembered nor searched (CAT-002).
    /// A part whose parent listing is not remembered is given the benefit
    /// of the doubt, since finding out would mean asking the database.
    pub fn may_list(&self, path: &[String]) -> bool {
        (0..path.len()).all(|depth| match self.get(&path[..depth]) {
            Some(listed) => listed.iter().any(|node| node.name == path[depth]),
            None => true,
        })
    }

    /// Hold the remembered listings to the connection's pins: listings
    /// made under other pins (or none) are forgotten, so a narrower pin
    /// never leaves names it no longer covers in the cache (CAT-002). The
    /// pins are kept in a small note beside the catalog, so this does not
    /// read the catalog itself.
    pub fn hold_to_pins(&self, pins: &[String]) {
        let (Some(file), Some(note)) = (&self.file, self.pins_note()) else {
            return;
        };
        let now = pins.join("\n");
        let before = std::fs::read_to_string(&note).unwrap_or_default();
        if before == now {
            return;
        }
        let _ = std::fs::remove_file(file);
        if now.is_empty() {
            let _ = std::fs::remove_file(&note);
        } else {
            let _ = write_private(&note, &now);
        }
    }

    fn pins_note(&self) -> Option<PathBuf> {
        Some(self.file.as_ref()?.with_extension("pins"))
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
                let _ = write_private(&note, reason);
            }
            None => {
                let _ = std::fs::remove_file(&note);
            }
        }
    }

    fn read_only_note(&self) -> Option<PathBuf> {
        Some(self.file.as_ref()?.with_extension("read-only-off"))
    }

    /// How the last connection made was protected on the wire, as
    /// negotiated: `verified`, `unverified` or `off`, kept beside the
    /// catalog so `status` can say so without connecting. (DIST-003)
    pub fn negotiated_tls(&self) -> Option<&'static str> {
        let text = std::fs::read_to_string(self.tls_note()?).ok()?;
        ["verified", "unverified", "off"]
            .into_iter()
            .find(|word| *word == text.trim())
    }

    /// Remember how the connection just made is protected.
    pub fn record_negotiated_tls(&self, tls: &str) {
        let Some(note) = self.tls_note() else { return };
        if self.negotiated_tls() != Some(tls) {
            let _ = write_private(&note, tls);
        }
    }

    fn tls_note(&self) -> Option<PathBuf> {
        Some(self.file.as_ref()?.with_extension("tls"))
    }

    /// Write the listings to disk, names and types only; those in memory
    /// keep their comments for this process.
    fn save(&mut self) {
        let Some(file) = &self.file else { return };
        let stored = Stored {
            stamp: self.stamp.clone(),
            listings: self
                .listings
                .iter()
                .map(|(path, nodes)| (path.clone(), names_and_types(nodes)))
                .collect(),
        };
        let Ok(text) = serde_json::to_string(&stored) else {
            return;
        };
        // Write beside the real file and then rename over it, so a crash
        // part-way through cannot leave a half-written cache.
        let draft = file.with_extension("json.tmp");
        if write_private(&draft, &text).is_ok() && std::fs::rename(&draft, file).is_ok() {
            self.modified = file_mtime(file);
        }
    }
}

/// The cache name for a catalog read from the local file at `path`: the
/// file's name, for whoever looks in the cache folder, and a hash of its
/// full path, so two files of the same name are kept apart.
pub fn file_cache_name(path: &Path) -> String {
    let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // FNV-1a: tiny, and the same in every build, unlike std's hasher.
    let hash = full
        .to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("file-{stem}-{hash:016x}")
}

/// Write `text` to `file`, readable by its owner only: the catalog names
/// what is in the person's databases. The folder is made if missing.
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut open = options.open(file)?;
    // A file left by an older gridpnt keeps its old mode when reopened.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        open.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    open.write_all(text.as_bytes())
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

    fn table(name: &str) -> crate::backend::CatalogNode {
        crate::backend::CatalogNode {
            name: name.into(),
            kind: crate::backend::NodeKind::Table,
            detail: String::new(),
            has_children: true,
        }
    }

    #[test]
    fn a_local_files_listing_is_used_only_while_its_stamp_matches() {
        let dir = std::env::temp_dir().join(format!("gridpnt-cache-stamp-{}", std::process::id()));
        let file = dir.join("catalog-file.json");
        let mut cache = CatalogCache::unread(file.clone());
        cache.hold_to(Some("v1"));
        cache.put(&[], &[table("orders")]);

        // A later start with the file unchanged draws from the copy.
        let mut again = CatalogCache::at(file.clone());
        again.hold_to(Some("v1"));
        assert_eq!(again.get(&[]).map(|nodes| nodes.len()), Some(1));

        // A changed file means nothing remembered is used.
        let mut changed = CatalogCache::at(file.clone());
        changed.hold_to(Some("v2"));
        assert_eq!(changed.get(&[]), None);
        assert!(changed.is_empty());

        // A server's catalog has no stamp and is left as it is.
        let mut server = CatalogCache::at(file);
        server.hold_to(None);
        assert!(server.get(&[]).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cache_written_before_stamps_is_still_read() {
        let dir = std::env::temp_dir().join(format!("gridpnt-cache-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("catalog-old.json");
        std::fs::write(
            &file,
            r#"{"":[{"name":"orders","kind":"Table","detail":"","has_children":true}]}"#,
        )
        .unwrap();
        assert_eq!(
            CatalogCache::at(file.clone()).get(&[]).map(|nodes| nodes.len()),
            Some(1)
        );
        // ...and for a local file, which must be read afresh once.
        let mut local = CatalogCache::at(file);
        local.hold_to(Some("v1"));
        assert_eq!(local.get(&[]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_cache_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("gridpnt-cache-mode-{}", std::process::id()));
        let file = dir.join("catalog-private.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, "{}").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut cache = CatalogCache::at(file.clone());
        cache.put(&[], &[table("orders")]);
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{mode:o}");
        cache.record_server_read_only_off(Some("refused"));
        let note = file.with_extension("read-only-off");
        let mode = std::fs::metadata(&note).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{mode:o}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The file holds names and types, never a comment: a comment is text a
    /// person wrote, and the grid shows it from the live listing. (CAT-001)
    #[test]
    fn a_written_cache_holds_no_comment_text() {
        use crate::backend::{CatalogNode, NodeKind};
        let dir = std::env::temp_dir().join(format!("gridpnt-cache-comments-{}", std::process::id()));
        let file = dir.join("catalog-commented.json");
        let mut cache = CatalogCache::unread(file.clone());
        let mut commented = table("orders");
        commented.detail = "the table's own note".into();
        let column = CatalogNode {
            name: "id".into(),
            kind: NodeKind::Column,
            detail: "bigint not null -- the customer's secret".into(),
            has_children: false,
        };
        cache.put(&[], &[commented]);
        cache.put(&["orders".into()], &[column]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("secret") && !text.contains("own note"), "{text}");
        assert!(text.contains("bigint not null"), "{text}");
        // What this process listed live still carries the comment.
        assert_eq!(
            cache.get(&["orders".into()]).unwrap()[0].detail,
            "bigint not null -- the customer's secret"
        );

        // A file written before, or planted, with comments gives none.
        std::fs::write(
            &file,
            r#"{"":[{"name":"id","kind":"Column","detail":"int -- planted words","has_children":false}]}"#,
        )
        .unwrap();
        assert_eq!(CatalogCache::at(file).get(&[]).unwrap()[0].detail, "int");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_of_the_same_name_in_two_folders_are_cached_apart() {
        let a = super::file_cache_name(std::path::Path::new("one/people.db"));
        let b = super::file_cache_name(std::path::Path::new("two/people.db"));
        assert!(a.starts_with("file-people-") && b.starts_with("file-people-"));
        assert_ne!(a, b);
    }
}
