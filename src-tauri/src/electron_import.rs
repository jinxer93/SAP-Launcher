//! One-time import from the Electron version's userData folder.
//!
//! Runs only when the new data folder has no launchers.json yet. JSON files are
//! copied as they are (the normal loaders validate and recover them). Stored
//! credentials were encrypted by Electron safeStorage: an AES-256-GCM key
//! protected with DPAPI in "Local State" (os_crypt.encrypted_key), and blobs of
//! `"v10" | 12-byte nonce | ciphertext+tag`. They are decrypted here and
//! re-encrypted with plain DPAPI in the schema-3 format. The Electron folder is
//! never modified.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::credentials::{self, Db, Item, ID_RE};
use crate::dpapi;
use crate::storage::safe_fs;
use crate::util::str_of;

const DATA_FILES: [&str; 3] = ["launchers.json", "todos.json", "schedules.json"];
const CRED_FILE: &str = "credentials.enc.json";

/// Electron userData candidates: the package name, then the product name.
pub fn find_electron_dir(appdata: &Path) -> Option<PathBuf> {
    ["sap-launcher-dashboard", "SAP Launcher Dashboard"]
        .iter()
        .map(|n| appdata.join(n))
        .find(|d| d.join("launchers.json").is_file())
}

/// Reads the safeStorage AES key from Electron's "Local State".
fn electron_key(dir: &Path) -> Result<Zeroizing<Vec<u8>>, String> {
    let state = safe_fs::read_json(&dir.join("Local State")).map_err(|e| format!("Local State: {e}"))?;
    let b64 = state.pointer("/os_crypt/encrypted_key").and_then(Value::as_str).ok_or("Local State has no encryption key")?;
    let wrapped = B64.decode(b64).map_err(|e| e.to_string())?;
    let wrapped = wrapped.strip_prefix(b"DPAPI").ok_or("unexpected key format")?;
    let key = Zeroizing::new(dpapi::unprotect(wrapped)?);
    if key.len() != 32 {
        return Err("unexpected key length".into());
    }
    Ok(key)
}

/// Decrypts one base64 safeStorage blob.
pub fn decrypt_blob(b64: &str, key: Option<&[u8]>) -> Result<Zeroizing<String>, String> {
    let blob = B64.decode(b64).map_err(|e| e.to_string())?;
    let plain = if let Some(rest) = blob.strip_prefix(b"v10") {
        let key = key.ok_or("no key")?;
        if rest.len() < 12 + 16 {
            return Err("blob too short".into());
        }
        let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
        let (nonce, ct) = rest.split_at(12);
        Zeroizing::new(cipher.decrypt(Nonce::from_slice(nonce), ct).map_err(|_| "decryption failed".to_string())?)
    } else {
        // Very old Electron builds used plain DPAPI.
        Zeroizing::new(dpapi::unprotect(&blob)?)
    };
    String::from_utf8(plain.to_vec()).map(Zeroizing::new).map_err(|e| e.to_string())
}

/// (id, label, user blob, password blob, updatedAt) of one Electron credential.
type ElectronItem = (String, String, String, String, Option<String>);

/// Reads an Electron credential file (schema 1 or 2).
fn electron_items(d: &Value) -> Option<Vec<ElectronItem>> {
    let items = d.get("items")?.as_object()?;
    let v2 = d.get("schemaVersion").and_then(Value::as_f64) == Some(2.0);
    let mut out = Vec::new();
    for (k, x) in items {
        let (id, label) = if v2 { (k.clone(), x.get("label").map(str_of)?) } else { (k.to_lowercase(), k.clone()) };
        if !ID_RE.is_match(&id) {
            continue;
        }
        let blob = |name: &str| x.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
        let updated = x.get("updatedAt").and_then(Value::as_str).map(String::from);
        out.push((id, label, blob("user"), blob("password"), updated));
    }
    Some(out)
}

fn import_credentials(old: &Path, new_dir: &Path) -> Result<(usize, Vec<String>), String> {
    let src = old.join(CRED_FILE);
    let raw = safe_fs::read_json(&src)
        .ok()
        .filter(|d| electron_items(d).is_some())
        .or_else(|| safe_fs::read_json(&safe_fs::with_suffix(&src, ".bak")).ok())
        .ok_or("the credential file could not be read")?;
    let items = electron_items(&raw).ok_or("unexpected credential format")?;
    let key = electron_key(old).ok();
    let mut db = Db { schema_version: credentials::SCHEMA, items: BTreeMap::new() };
    let mut failed = Vec::new();
    for (id, label, user, password, updated_at) in items {
        let pair = decrypt_blob(&user, key.as_deref().map(|k| k.as_slice()))
            .and_then(|u| Ok((u, decrypt_blob(&password, key.as_deref().map(|k| k.as_slice()))?)));
        let (u, p) = match pair {
            Ok(pair) => pair,
            Err(_) => {
                failed.push(label.clone());
                (Zeroizing::new(String::new()), Zeroizing::new(String::new()))
            }
        };
        db.items.insert(id, Item { label, user: credentials::enc(&u)?, password: credentials::enc(&p)?, updated_at });
    }
    let n = db.items.len() - failed.len();
    safe_fs::write_json_atomic(&new_dir.join(CRED_FILE), &db).map_err(|e| e.to_string())?;
    Ok((n, failed))
}

/// Returns a message describing what was imported, or None when nothing was done.
pub fn run(new_dir: &Path, appdata: &Path) -> Option<String> {
    if new_dir.join("launchers.json").exists() {
        return None;
    }
    let old = find_electron_dir(appdata)?;
    if fs::create_dir_all(new_dir).is_err() {
        return None;
    }
    let mut copied = Vec::new();
    for name in DATA_FILES {
        let src = old.join(name);
        if src.is_file() && fs::copy(&src, new_dir.join(name)).is_ok() {
            copied.push(name);
            let bak = safe_fs::with_suffix(&src, ".bak");
            if bak.is_file() {
                let _ = fs::copy(&bak, safe_fs::with_suffix(&new_dir.join(name), ".bak"));
            }
        }
    }
    let mut msg = format!(
        "Data from the previous (Electron) version was imported from \"{}\": {}.",
        old.display(),
        if copied.is_empty() { "no data files".to_string() } else { copied.join(", ") }
    );
    if old.join(CRED_FILE).is_file() && !new_dir.join(CRED_FILE).exists() {
        match import_credentials(&old, new_dir) {
            Ok((n, failed)) => {
                msg += &format!(" {n} credential{} imported.", if n == 1 { "" } else { "s" });
                if !failed.is_empty() {
                    msg += &format!(
                        " These credentials could not be decrypted; open Settings and enter their user ID and password again: {}.",
                        failed.join(", ")
                    );
                }
            }
            Err(e) => msg += &format!(" Credentials could not be imported ({e}); add them again in Settings."),
        }
    }
    msg += " The old files were left unchanged.";
    Some(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes_gcm::aead::Aead;

    fn v10(key: &[u8], plain: &str) -> String {
        let cipher = Aes256Gcm::new_from_slice(key).unwrap();
        let nonce = [7u8; 12];
        let ct = cipher.encrypt(Nonce::from_slice(&nonce), plain.as_bytes()).unwrap();
        let mut blob = b"v10".to_vec();
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ct);
        B64.encode(blob)
    }

    #[test]
    fn decrypts_v10_blob() {
        let key = [42u8; 32];
        let b = v10(&key, "s3cret €");
        assert_eq!(decrypt_blob(&b, Some(&key)).unwrap().as_str(), "s3cret €");
        assert!(decrypt_blob(&b, Some(&[1u8; 32])).is_err());
        assert!(decrypt_blob(&b, None).is_err());
    }

    #[test]
    fn reads_v1_and_v2_item_shapes() {
        let v2 = serde_json::json!({ "schemaVersion": 2, "items": { "cred-1": { "label": "L", "user": "u", "password": "p" } } });
        assert_eq!(electron_items(&v2).unwrap()[0].1, "L");
        let v1 = serde_json::json!({ "items": { "RP1-500": { "user": "u", "password": "p" } } });
        let i = electron_items(&v1).unwrap();
        assert_eq!((i[0].0.as_str(), i[0].1.as_str()), ("rp1-500", "RP1-500"));
    }

    #[cfg(windows)]
    #[test]
    fn full_import_from_fake_electron_dir() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("sap-launcher-dashboard");
        fs::create_dir_all(&old).unwrap();
        let key = [9u8; 32];
        let mut wrapped = b"DPAPI".to_vec();
        wrapped.extend(dpapi::protect(&key).unwrap());
        fs::write(old.join("Local State"), serde_json::json!({ "os_crypt": { "encrypted_key": B64.encode(wrapped) } }).to_string()).unwrap();
        fs::write(old.join("launchers.json"), crate::config::BUNDLED).unwrap();
        fs::write(old.join("todos.json"), r#"{"schemaVersion":2,"items":[]}"#).unwrap();
        let creds = serde_json::json!({ "schemaVersion": 2, "items": {
            "cred-ok": { "label": "Good", "user": v10(&key, "me"), "password": v10(&key, "pw") },
            "cred-bad": { "label": "Bad", "user": v10(&[1u8; 32], "x"), "password": v10(&key, "pw") }
        }});
        fs::write(old.join(CRED_FILE), creds.to_string()).unwrap();

        let new_dir = root.path().join("new");
        let msg = run(&new_dir, root.path()).unwrap();
        assert!(msg.contains("1 credential imported") && msg.contains("Bad"), "{msg}");
        assert!(new_dir.join("todos.json").exists());

        let mut store = credentials::CredentialStore::new(new_dir.join(CRED_FILE));
        let s = store.load("cred-ok").unwrap().unwrap();
        assert_eq!((s.username.as_str(), s.password.as_str()), ("me", "pw"));
        assert_eq!(store.list().len(), 2);

        // Second run does nothing.
        assert!(run(&new_dir, root.path()).is_none());
    }
}
