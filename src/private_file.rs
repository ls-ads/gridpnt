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
