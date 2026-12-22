//! Stored SAP credentials (port of src/main/credential-service.js).
//!
//! User IDs and passwords are encrypted with Windows DPAPI (CurrentUser).
//! Only the label is stored in clear so it can be shown in dropdowns.
//! Passwords are never returned to the renderer.
//!
//! File format (schemaVersion 3): `{ items: { <id>: { label, user, password, updatedAt } } }`
//! where `user` and `password` are base64 DPAPI blobs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::LazyLock;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::dpapi;
use crate::storage::safe_fs;
use crate::util::{str_of, str_or_empty};

pub const SCHEMA: u32 = 3;
pub static ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9-]{3,40}$").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub label: String,
    pub user: String,
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Db {
    pub schema_version: u32,
    pub items: BTreeMap<String, Item>,
}

impl Db {
    pub fn blank() -> Db {
        Db { schema_version: SCHEMA, items: BTreeMap::new() }
    }
}

/// What the renderer may see: id, label and user ID. Never the password.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicCredential {
    pub id: String,
    pub label: String,
    pub user_id: String,
}

pub struct Secret {
    pub username: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

pub fn enc(s: &str) -> Result<String, String> {
    Ok(B64.encode(dpapi::protect(s.as_bytes())?))
}

pub fn dec(s: &str) -> Result<Zeroizing<String>, String> {
    let raw = Zeroizing::new(B64.decode(s).map_err(|e| e.to_string())?);
    let plain = Zeroizing::new(dpapi::unprotect(&raw)?);
    String::from_utf8(plain.to_vec()).map(Zeroizing::new).map_err(|e| e.to_string())
}

fn normalize(d: &Value) -> Result<Db, String> {
    if !d.get("items").is_some_and(Value::is_object) {
        return Err("unexpected format".into());
    }
    if d.get("schemaVersion").and_then(Value::as_f64) != Some(SCHEMA as f64) {
        return Err("unexpected format".into());
    }
    let db: Db = serde_json::from_value(d.clone()).map_err(|_| "unexpected format".to_string())?;
    Ok(Db { schema_version: SCHEMA, items: db.items.into_iter().filter(|(id, _)| ID_RE.is_match(id)).collect() })
}

pub struct CredentialStore {
    file: PathBuf,
    warning: Option<String>,
    corrupt_kept: Option<PathBuf>,
    corrupt_handled: bool,
    recovery_reported: bool,
    /// The last read could not open the file and returned the backup instead.
    fallback: bool,
}

impl CredentialStore {
    pub fn new(file: PathBuf) -> Self {
        CredentialStore { file, warning: None, corrupt_kept: None, corrupt_handled: false, recovery_reported: false, fallback: false }
    }

    fn recover_db(&mut self, what: &str, err: &str, heal: bool) -> Db {
        if heal && !self.corrupt_handled {
            self.corrupt_handled = true;
            self.corrupt_kept = safe_fs::preserve_corrupt(&self.file);
        }
        let kept = self.corrupt_kept.as_ref().map(|k| format!(" A copy was kept at \"{}\".", k.display())).unwrap_or_default();
        let restored = safe_fs::read_json(&safe_fs::with_suffix(&self.file, ".bak")).ok().and_then(|b| normalize(&b).ok());
        if !self.recovery_reported {
            self.recovery_reported = true;
            let mut w = format!("The stored credentials {what} ({err}).{kept} ");
            w += if restored.is_some() {
                "The last good backup was restored."
            } else {
                "No usable backup was found, so the credential list starts empty."
            };
            if !heal {
                w += " The original file was left untouched.";
            }
            self.warning = Some(w);
        }
        let clean = restored.unwrap_or_else(Db::blank);
        // Only write over a genuinely damaged file; a locked/unreadable one is left alone.
        // Once the primary is healed it is safe to back it up again.
        if heal && safe_fs::write_json_atomic(&self.file, &clean).is_ok() {
            self.corrupt_handled = false;
        }
        clean
    }

    /// Fails when the file cannot be opened right now (see `atomic_write`).
    pub fn check_readable(&mut self) -> Result<(), String> {
        self.read_db();
        if self.fallback { Err(safe_fs::UNREADABLE.into()) } else { Ok(()) }
    }

    pub fn read_db(&mut self) -> Db {
        self.fallback = false;
        let text = match safe_fs::read_text(&self.file) {
            Ok(t) => t,
            Err(e) if e.is_not_found() => return Db::blank(),
            Err(e) => {
                self.fallback = true;
                return self.recover_db("could not be read", &e.to_string(), false);
            }
        };
        match safe_fs::parse_json(&text).map_err(|e| e.to_string()).and_then(|d| normalize(&d)) {
            Ok(db) => db,
            Err(e) => self.recover_db("file is damaged", &e, true),
        }
    }

    fn atomic_write(&self, d: &Db) -> Result<(), String> {
        // `d` is based on the backup: saving it could drop newer credentials.
        if self.fallback {
            return Err(safe_fs::UNREADABLE.into());
        }
        // If we recovered from damage, the current file is still the damaged one;
        // do not let backup_if_valid replace the good .bak with it.
        if !self.corrupt_handled {
            safe_fs::backup_if_valid(&self.file);
        }
        safe_fs::write_json_atomic(&self.file, d).map_err(|e| e.to_string())
    }

    pub fn list(&mut self) -> Vec<PublicCredential> {
        let mut v: Vec<PublicCredential> = self
            .read_db()
            .items
            .into_iter()
            .map(|(id, x)| PublicCredential {
                id,
                label: x.label,
                // Undecryptable (for example under another Windows account) -> empty.
                user_id: dec(&x.user).map(|s| s.to_string()).unwrap_or_default(),
            })
            .collect();
        v.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()).then_with(|| a.label.cmp(&b.label)));
        v
    }

    pub fn ids(&mut self) -> Vec<String> {
        self.read_db().items.into_keys().collect()
    }

    /// `d` is `{ id, label, username, password }` from the renderer.
    pub fn save(&mut self, d: &Value) -> Result<(), String> {
        let id = d.get("id").map(str_of).unwrap_or_default();
        if !ID_RE.is_match(&id) {
            return Err("Invalid credential ID".into());
        }
        let label = str_or_empty(d.get("label")).trim().to_string();
        let username = Zeroizing::new(str_or_empty(d.get("username")).trim().to_string());
        let password = Zeroizing::new(str_or_empty(d.get("password")));
        if label.is_empty() || label.chars().count() > 40 {
            return Err("Label is required (max 40 characters)".into());
        }
        if username.is_empty() {
            return Err("User ID is required".into());
        }
        self.check_readable()?;
        let mut db = self.read_db();
        let existing = db.items.get(&id).cloned();
        if existing.is_none() && password.is_empty() {
            return Err("Password is required for a new credential".into());
        }
        let lower = label.to_lowercase();
        if db.items.iter().any(|(other, x)| *other != id && x.label.to_lowercase() == lower) {
            return Err(format!("Label \"{label}\" is already used"));
        }
        let password = match (password.is_empty(), existing) {
            (false, _) => enc(&password)?,
            (true, Some(x)) => x.password, // blank = keep current password
            (true, None) => unreachable!(),
        };
        db.items.insert(id, Item { label, user: enc(&username)?, password, updated_at: Some(crate::now_iso()) });
        self.atomic_write(&db)
    }

    pub fn load(&mut self, id: &str) -> Result<Option<Secret>, String> {
        let Some(x) = self.read_db().items.remove(id) else { return Ok(None) };
        Ok(Some(Secret { username: dec(&x.user)?, password: dec(&x.password)? }))
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        let mut db = self.read_db();
        db.items.remove(id);
        self.atomic_write(&db)
    }

    /// Returns the recovery warning once, so the UI can tell the user what happened.
    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn save_list_load_remove() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("credentials.enc.json");
        let mut s = CredentialStore::new(f.clone());
        assert!(s.save(&json!({ "id": "cred-1", "label": "B prod", "username": "u1" })).unwrap_err().contains("Password is required"));
        s.save(&json!({ "id": "cred-1", "label": " B prod ", "username": " u1 ", "password": "pw1" })).unwrap();
        s.save(&json!({ "id": "cred-2", "label": "a dev", "username": "u2", "password": "pw2" })).unwrap();
        assert!(s.save(&json!({ "id": "cred-3", "label": "A DEV", "username": "u3", "password": "x" })).unwrap_err().contains("already used"));

        let l = s.list();
        assert_eq!(l.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["a dev", "B prod"]);
        assert_eq!(l[1].user_id, "u1");
        let text = fs::read_to_string(&f).unwrap();
        assert!(!text.contains("pw1") && !text.contains("\"u1\""), "secrets are encrypted");

        // Blank password keeps the current one.
        s.save(&json!({ "id": "cred-1", "label": "B prod", "username": "u1b", "password": "" })).unwrap();
        let sec = s.load("cred-1").unwrap().unwrap();
        assert_eq!((sec.username.as_str(), sec.password.as_str()), ("u1b", "pw1"));

        s.remove("cred-1").unwrap();
        assert!(s.load("cred-1").unwrap().is_none());
    }

    #[test]
    fn locked_file_is_never_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("credentials.enc.json");
        let mut s = CredentialStore::new(f.clone());
        s.save(&json!({ "id": "cred-1", "label": "one", "username": "u", "password": "p" })).unwrap();
        s.save(&json!({ "id": "cred-2", "label": "two", "username": "u", "password": "p" })).unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&f).unwrap();
        assert_eq!(s.list().len(), 1, "the backup is shown meanwhile");
        assert_eq!(s.save(&json!({ "id": "cred-3", "label": "three", "username": "u", "password": "p" })).unwrap_err(), safe_fs::UNREADABLE);
        assert_eq!(s.remove("cred-1").unwrap_err(), safe_fs::UNREADABLE);
        drop(lock);
        assert_eq!(s.list().len(), 2);
    }

    #[test]
    fn damaged_file_recovers_from_backup() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("credentials.enc.json");
        let mut s = CredentialStore::new(f.clone());
        s.save(&json!({ "id": "cred-1", "label": "one", "username": "u", "password": "p" })).unwrap();
        s.save(&json!({ "id": "cred-2", "label": "two", "username": "u", "password": "p" })).unwrap();
        fs::write(&f, "][").unwrap();
        let mut s = CredentialStore::new(f);
        assert_eq!(s.list().len(), 1);
        let w = s.take_warning().unwrap();
        assert!(w.contains("file is damaged") && w.contains("The last good backup was restored."), "{w}");
    }
}
