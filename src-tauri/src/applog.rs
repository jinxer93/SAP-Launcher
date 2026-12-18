//! A tiny append-only log in the data folder (`sap-launcher.log`).
//!
//! The release build has no console, so `eprintln!` output is lost; failures
//! that are not shown to the user (for example a scheduled task that could not
//! be saved) are written here instead. Never pass user IDs or passwords.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const MAX_BYTES: u64 = 256 * 1024;

static FILE: OnceLock<PathBuf> = OnceLock::new();
static WRITE: Mutex<()> = Mutex::new(());

/// Sets the data folder. Until this is called, `warn` only prints to stderr.
pub fn init(dir: PathBuf) {
    let _ = FILE.set(dir.join("sap-launcher.log"));
}

/// Writes one timestamped line; when the log passes 256 KB it is renamed to
/// `sap-launcher.log.1` first (one old file is kept).
pub fn warn(msg: &str) {
    eprintln!("{msg}");
    let Some(file) = FILE.get() else { return };
    let _guard = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    if fs::metadata(file).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = fs::rename(file, crate::storage::safe_fs::with_suffix(file, ".1"));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(f, "{} {msg}", crate::now_iso());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn writes_and_rotates() {
        let dir = tempfile::tempdir().unwrap();
        super::init(dir.path().to_path_buf());
        let file = dir.path().join("sap-launcher.log");
        super::warn("first");
        assert!(std::fs::read_to_string(&file).unwrap().ends_with(" first\n"));
        std::fs::write(&file, vec![b'x'; super::MAX_BYTES as usize + 1]).unwrap();
        super::warn("second");
        assert!(dir.path().join("sap-launcher.log.1").exists());
        assert!(std::fs::read_to_string(&file).unwrap().ends_with(" second\n"));
    }
}
