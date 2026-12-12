//! Short-lived input to an external program. Set permissions at creation and
//! unlink on every return path, including a failed write or child launch.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use ring::rand::{SecureRandom, SystemRandom};

pub(crate) struct TempFile(PathBuf);

impl TempFile {
    pub fn create(dir: &Path, prefix: &str, ext: &str, contents: &str) -> Result<Self, String> {
        let mut random = [0; 16];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| "cannot generate temporary filename")?;
        let path = dir.join(format!("{prefix}-{:032x}.{ext}", u128::from_le_bytes(random)));
        Self::create_at(path, ext, contents)
    }

    /// Create `path` afresh, readable by its owner only: an existing file,
    /// or a link someone planted there, is refused rather than written
    /// through.
    fn create_at(path: PathBuf, ext: &str, contents: &str) -> Result<Self, String> {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|e| format!("cannot create temporary {ext} file: {e}"))?;
        let tmp = Self(path);
        file.write_all(contents.as_bytes())
            .map_err(|e| format!("cannot write temporary {ext} file: {e}"))?;
        Ok(tmp)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gridpnt-private-file-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_temporary_file_is_new_private_and_removed_when_dropped() {
        let dir = scratch("made");
        let tmp = TempFile::create(&dir, "gridpnt-edit", "ini", "secret = no\n").unwrap();
        let path = tmp.path().to_path_buf();
        assert_eq!(fs::read_to_string(&path).unwrap(), "secret = no\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{mode:o}");
        }
        drop(tmp);
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_already_there_is_refused_not_overwritten() {
        let dir = scratch("taken");
        let path = dir.join("taken.ini");
        fs::write(&path, "theirs").unwrap();
        let refused = TempFile::create_at(path.clone(), "ini", "ours");
        assert!(refused.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        #[cfg(unix)]
        {
            // A link planted at the path is not followed.
            let target = dir.join("target");
            let link = dir.join("link.ini");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(TempFile::create_at(link, "ini", "ours").is_err());
            assert!(!target.exists());
        }
        let _ = fs::remove_dir_all(dir);
    }
}
