//! Crash-safe JSON file helpers (port of src/main/storage/safe-fs.js).

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

/// Shown when a change is refused because the current file cannot be read, so
/// saving could overwrite data the app has not seen.
pub const UNREADABLE: &str =
    "A saved data file cannot be read right now (another program may be using it), so nothing was saved. Try again in a moment.";

/// A virus scanner or backup tool usually holds a file only briefly.
const LOCK_RETRIES: u32 = 5;
const LOCK_WAIT: Duration = Duration::from_millis(40);

/// Why a JSON file could not be read.
///
/// `Io` is a file-system error (for example a locked file). It is likely
/// temporary, so callers leave the file untouched. `Parse` means the file was
/// read but is damaged, so callers may preserve and replace it.
#[derive(Debug)]
pub enum ReadError {
    Io(io::Error),
    Parse(String),
}

impl ReadError {
    pub fn is_not_found(&self) -> bool {
        matches!(self, ReadError::Io(e) if e.kind() == io::ErrorKind::NotFound)
    }
    pub fn is_transient(&self) -> bool {
        matches!(self, ReadError::Io(_))
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::Io(e) => write!(f, "{e}"),
            ReadError::Parse(m) => write!(f, "{m}"),
        }
    }
}

/// Appends a suffix to a path: `file.json` + `.bak` = `file.json.bak`.
pub fn with_suffix(file: &Path, suffix: &str) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// UTC timestamp that is safe in Windows file names, e.g. `2026-12-18T10-11-12-345Z`.
pub fn timestamp() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
        .replace([':', '.'], "-")
}

/// Copies a damaged file aside so a later write cannot destroy the only copy.
pub fn preserve_corrupt(file: &Path) -> Option<PathBuf> {
    let dest = with_suffix(file, &format!(".corrupt-{}", timestamp()));
    fs::copy(file, &dest).ok().map(|_| dest)
}

/// ERROR_SHARING_VIOLATION or ERROR_LOCK_VIOLATION.
fn is_locked(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// Reads a file, waiting up to about 200 ms while another program locks it.
fn read_bytes(file: &Path) -> io::Result<Vec<u8>> {
    for _ in 0..LOCK_RETRIES {
        match fs::read(file) {
            Err(e) if is_locked(&e) => std::thread::sleep(LOCK_WAIT),
            other => return other,
        }
    }
    fs::read(file)
}

pub fn read_text(file: &Path) -> Result<String, ReadError> {
    let bytes = read_bytes(file).map_err(ReadError::Io)?;
    // Tolerate a UTF-8 BOM, which Windows editors sometimes add.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    String::from_utf8(bytes.to_vec()).map_err(|e| ReadError::Parse(e.to_string()))
}

pub fn parse_json(text: &str) -> Result<Value, ReadError> {
    serde_json::from_str(text).map_err(|e| ReadError::Parse(e.to_string()))
}

pub fn read_json(file: &Path) -> Result<Value, ReadError> {
    parse_json(&read_text(file)?)
}

/// Writes pretty JSON to `<file>.tmp`, then renames it over `file`.
pub fn write_json_atomic<T: Serialize + ?Sized>(file: &Path, data: &T) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = with_suffix(file, ".tmp");
    let text = serde_json::to_string_pretty(data).map_err(io::Error::other)?;
    fs::write(&tmp, text)?;
    fs::rename(&tmp, file)
}

/// Backs up the current file only when it is valid JSON, so a damaged file
/// never replaces a known-good `.bak`.
pub fn backup_if_valid(file: &Path) {
    if !file.exists() || read_json(file).is_err() {
        return;
    }
    let _ = fs::copy(file, with_suffix(file, ".bak"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn timestamp_has_no_colons_or_dots() {
        let t = timestamp();
        assert!(!t.contains(':') && !t.contains('.'), "{t}");
        assert!(t.ends_with('Z'));
    }

    #[test]
    fn atomic_write_and_backup() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("sub").join("a.json");
        write_json_atomic(&f, &json!({"a": 1})).unwrap();
        assert_eq!(read_json(&f).unwrap(), json!({"a": 1}));
        assert!(!with_suffix(&f, ".tmp").exists());

        backup_if_valid(&f);
        assert_eq!(read_json(&with_suffix(&f, ".bak")).unwrap(), json!({"a": 1}));

        // A damaged file must not replace the good backup.
        fs::write(&f, "{oops").unwrap();
        backup_if_valid(&f);
        assert_eq!(read_json(&with_suffix(&f, ".bak")).unwrap(), json!({"a": 1}));

        let kept = preserve_corrupt(&f).unwrap();
        assert_eq!(fs::read_to_string(kept).unwrap(), "{oops");
    }

    #[cfg(windows)]
    #[test]
    fn a_briefly_locked_file_is_retried() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.json");
        fs::write(&f, "{}").unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&f).unwrap();
        assert!(read_json(&f).unwrap_err().is_transient(), "still locked after the retries");
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            drop(lock);
        });
        assert_eq!(read_json(&f).unwrap(), json!({}));
        t.join().unwrap();
    }

    #[test]
    fn missing_file_is_not_found_and_transient() {
        let dir = tempfile::tempdir().unwrap();
        let e = read_json(&dir.path().join("nope.json")).unwrap_err();
        assert!(e.is_not_found() && e.is_transient());
        let f = dir.path().join("bad.json");
        fs::write(&f, "nope").unwrap();
        assert!(!read_json(&f).unwrap_err().is_transient());
    }
}
