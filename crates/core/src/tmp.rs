//! Temporary files that other users of the computer cannot see or prepare.
use crate::error::*;
use std::path::PathBuf;

/// A private temporary directory, removed when dropped.
pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new() -> Result<TempDir> {
        for _ in 0..100 {
            let mut r = [0u8; 8];
            crate::crypto::random(&mut r)?;
            let r = u64::from_le_bytes(r);
            let d = std::env::temp_dir().join(format!("r7z-{}-{:x}", std::process::id(), r));
            #[allow(unused_mut)]
            let mut b = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            // Fails if the name exists, so nobody can prepare it for us.
            if b.create(&d).is_ok() {
                return Ok(TempDir(d));
            }
        }
        Err(Error::Msg("cannot create a temporary folder".into()))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A temporary file that goes when this does.
pub struct Spill {
    pub f: std::fs::File,
    // Dropped second: Windows does not remove open files.
    _dir: TempDir,
}
impl Spill {
    pub fn new() -> Result<Spill> {
        let d = TempDir::new()?;
        let f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(d.0.join("spill"))?;
        Ok(Spill { f, _dir: d })
    }
}
