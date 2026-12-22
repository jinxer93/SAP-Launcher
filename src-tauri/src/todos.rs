//! To-do list storage (port of src/main/storage/local-json-adapter.js).

use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};

use crate::schedule_date::is_iso_date;
use crate::storage::safe_fs::{self, ReadError};
use crate::util::{str_of, str_or_empty, trim_clip, truthy};

const SCHEMA: u32 = 2;
static SCHEDULE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9-]{3,40}$").unwrap());
static ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9-]+$").unwrap());

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub id: String,
    pub text: String,
    pub completed: bool,
    pub due_date: Option<String>,
    pub order: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrence_date: Option<String>,
}

pub struct TodoStore {
    file: PathBuf,
    warning: Option<String>,
    corrupt_kept: Option<PathBuf>,
    recovered: bool,
    warning_reported: bool,
    /// The last read could not open the file and returned the backup instead.
    fallback: bool,
}

/// Accepts schema 1 or 2 with an `items` array.
fn items_of(d: &Value) -> Result<Vec<Value>, String> {
    let v = d.get("schemaVersion").and_then(Value::as_f64);
    match (v, d.get("items").and_then(Value::as_array)) {
        (Some(v), Some(items)) if v == 1.0 || v == SCHEMA as f64 => Ok(items.clone()),
        _ => Err("unexpected format".into()),
    }
}

/// Sanitises items from the renderer (or the scheduler) before they are saved.
pub fn clean_items(items: &[Value]) -> Vec<TodoItem> {
    items
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let id = x.get("id").map(str_of).filter(|s| ID_RE.is_match(s)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let due = str_or_empty(x.get("dueDate"));
            let sid = str_or_empty(x.get("scheduleId"));
            let occ = str_or_empty(x.get("occurrenceDate"));
            // Instances created by a recurring schedule keep their link so the
            // scheduler can dedupe and Settings can clean up removed schedules.
            let linked = SCHEDULE_RE.is_match(&sid) && is_iso_date(&occ);
            TodoItem {
                id,
                text: trim_clip(&str_or_empty(x.get("text")), 300),
                completed: x.get("completed").is_some_and(truthy),
                due_date: is_iso_date(&due).then_some(due),
                order: i,
                schedule_id: linked.then_some(sid),
                occurrence_date: linked.then_some(occ),
            }
        })
        .filter(|x| !x.text.is_empty())
        .collect()
}

impl TodoStore {
    pub fn new(file: PathBuf) -> Self {
        TodoStore { file, warning: None, corrupt_kept: None, recovered: false, warning_reported: false, fallback: false }
    }

    /// Whether the last `read` returned the backup because the file could not
    /// be opened. Such a list is fine to show but must never be saved.
    pub fn is_fallback(&self) -> bool {
        self.fallback
    }

    /// Like `read`, but an error when the file cannot be opened. Use this for
    /// every list that is changed and saved again, or synced.
    pub fn read_current(&mut self) -> Result<Vec<Value>, String> {
        let items = self.read();
        if self.fallback { Err(safe_fs::UNREADABLE.into()) } else { Ok(items) }
    }

    /// Reads the current items from disk, recovering a damaged file.
    pub fn read(&mut self) -> Vec<Value> {
        self.fallback = false;
        let text = match safe_fs::read_text(&self.file) {
            Ok(t) => t,
            Err(e) if e.is_not_found() => return vec![],
            Err(e) => {
                self.fallback = true;
                return self.recover("could not be read", &e.to_string(), false);
            }
        };
        match safe_fs::parse_json(&text).and_then(|d| items_of(&d).map_err(ReadError::Parse)) {
            Ok(items) => items,
            Err(e) => self.recover("is damaged", &e.to_string(), true),
        }
    }

    fn recover(&mut self, what: &str, err: &str, heal: bool) -> Vec<Value> {
        if heal && self.corrupt_kept.is_none() {
            self.corrupt_kept = safe_fs::preserve_corrupt(&self.file);
        }
        let restored = safe_fs::read_json(&safe_fs::with_suffix(&self.file, ".bak"))
            .ok()
            .and_then(|b| items_of(&b).ok());
        if !self.warning_reported {
            self.warning_reported = true;
            let mut w = format!("The to-do file {what} ({err}).");
            if let Some(k) = &self.corrupt_kept {
                w += &format!(" A copy was kept at \"{}\".", k.display());
            }
            w += if restored.is_some() { " The last backup was restored." } else { " The list starts empty." };
            if !heal {
                w += " The original file was left untouched.";
            }
            self.warning = Some(w);
        }
        let items = restored.unwrap_or_default();
        // Only write over a genuinely damaged file; a locked/unreadable one is left alone.
        // On failure, keep recovered=true so save() cannot replace the good .bak.
        if heal && self.persist(&json!({ "schemaVersion": SCHEMA, "items": items })).is_err() {
            self.recovered = true;
        }
        items
    }

    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    fn persist(&self, d: &Value) -> std::io::Result<()> {
        safe_fs::write_json_atomic(&self.file, d)
    }

    pub fn save(&mut self, items: &[Value]) -> Result<Vec<Value>, String> {
        if items.len() > 1000 {
            return Err("Invalid to-do data".into());
        }
        let clean = clean_items(items);
        // After a recovery the current file is the damaged one; keep the good .bak intact.
        if !self.recovered {
            safe_fs::backup_if_valid(&self.file);
        }
        let doc = json!({
            "schemaVersion": SCHEMA,
            "updatedAt": crate::now_iso(),
            "items": clean,
        });
        self.persist(&doc).map_err(|e| e.to_string())?;
        Ok(doc["items"].as_array().cloned().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn clean_items_sanitises() {
        let c = clean_items(&[
            json!({ "id": "ABC", "text": "  hello ", "completed": 1, "dueDate": "2026-12-18" }),
            json!({ "id": "abc-1", "text": "   " }),
            json!({ "id": "abc-2", "text": "linked", "scheduleId": "sch-1", "occurrenceDate": "2026-12-18", "dueDate": "2026-02-30" }),
            json!({ "id": "abc-3", "text": "half", "scheduleId": "sch-1" }),
        ]);
        assert_eq!(c.len(), 3);
        assert_ne!(c[0].id, "ABC");
        assert_eq!(c[0].text, "hello");
        assert!(c[0].completed);
        assert_eq!(c[1].order, 2);
        assert_eq!(c[1].schedule_id.as_deref(), Some("sch-1"));
        assert_eq!(c[1].due_date, None);
        assert_eq!(c[2].schedule_id, None);
        let v = serde_json::to_value(&c[2]).unwrap();
        assert!(v.get("scheduleId").is_none());
        assert_eq!(v["dueDate"], Value::Null);
    }

    #[test]
    fn recover_from_damage_and_keep_backup() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("todos.json");
        let mut s = TodoStore::new(f.clone());
        assert!(s.read().is_empty());
        s.save(&[json!({ "id": "a1", "text": "one" })]).unwrap();
        s.save(&[json!({ "id": "a1", "text": "one" }), json!({ "id": "a2", "text": "two" })]).unwrap();
        fs::write(&f, "garbage").unwrap();
        let mut s = TodoStore::new(f.clone());
        let items = s.read();
        assert_eq!(items.len(), 1, "restored the .bak (previous good version)");
        assert!(s.take_warning().unwrap().contains("The to-do file is damaged"));
        assert_eq!(s.read().len(), 1, "healed file reads cleanly");
    }

    #[test]
    fn schema_1_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("todos.json");
        fs::write(&f, r#"{"schemaVersion":1,"items":[{"id":"a","text":"x"}]}"#).unwrap();
        assert_eq!(TodoStore::new(f).read().len(), 1);
    }
}
