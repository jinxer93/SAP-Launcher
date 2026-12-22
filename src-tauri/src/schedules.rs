//! Scheduled-task definitions plus the per-schedule "last triggered" watermark
//! (port of src/main/schedule-service.js). Definitions are edited in Settings;
//! the watermark is owned by the scheduler.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::schedule_date::{is_iso_date, Unit};
use crate::scheduler::Watermarks;
use crate::storage::safe_fs::{self, ReadError};
use crate::util::{int_in, str_of, str_or_empty, trim_clip, truthy};

static ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9-]{3,40}$").unwrap());

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: String,
    pub text: String,
    pub every: u32,
    pub unit: String,
    pub start_date: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Doc {
    schema_version: u32,
    schedules: Vec<Schedule>,
    last_triggered: Watermarks,
}

fn blank() -> Doc {
    Doc { schema_version: 1, schedules: vec![], last_triggered: Watermarks::new() }
}

fn clean_schedule(x: &Value, seen: &mut HashSet<String>) -> Result<Schedule, String> {
    if !x.is_object() {
        return Err("Invalid scheduled task".into());
    }
    let id = str_or_empty(x.get("id"));
    if !ID_RE.is_match(&id) || seen.contains(&id) {
        return Err("Invalid or duplicate scheduled-task ID".into());
    }
    seen.insert(id.clone());
    let text = trim_clip(&str_or_empty(x.get("text")), 300);
    if text.is_empty() {
        return Err("Scheduled tasks need a task name".into());
    }
    let every = int_in(x.get("every"), 1, 999)
        .ok_or_else(|| "Repeat interval must be a whole number between 1 and 999".to_string())?;
    let unit = x.get("unit").and_then(Value::as_str).and_then(Unit::parse)
        .ok_or_else(|| "Repeat unit must be days, weeks, months or years".to_string())?;
    let start_date = str_or_empty(x.get("startDate"));
    if !is_iso_date(&start_date) {
        return Err("Scheduled tasks need a valid start date".into());
    }
    Ok(Schedule {
        id,
        text,
        every: every as u32,
        unit: unit.as_str().into(),
        start_date,
        enabled: x.get("enabled") != Some(&Value::Bool(false)),
    })
}

/// Validates a list of schedules from the renderer or from disk.
pub fn clean_list(list: &Value) -> Result<Vec<Schedule>, String> {
    let arr = list.as_array().filter(|a| a.len() <= 200).ok_or_else(|| "Invalid scheduled-task data".to_string())?;
    let mut seen = HashSet::new();
    arr.iter().map(|x| clean_schedule(x, &mut seen)).collect()
}

/// Brings the to-do list in line with freshly saved schedules: a pending
/// instance of a removed schedule is dropped (completed history stays), and a
/// pending instance of a renamed schedule takes the new text.
/// Returns the new list and whether anything changed.
pub fn reconcile_todos(items: Vec<Value>, saved: &[Schedule]) -> (Vec<Value>, bool) {
    let by_id: HashMap<&str, &Schedule> = saved.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut changed = false;
    let mut next = Vec::with_capacity(items.len());
    for mut item in items {
        let sid = str_or_empty(item.get("scheduleId"));
        let done = item.get("completed").is_some_and(truthy);
        if !sid.is_empty() && !done {
            let Some(s) = by_id.get(sid.as_str()) else {
                changed = true;
                continue;
            };
            if item.get("text").and_then(Value::as_str) != Some(s.text.as_str()) {
                changed = true;
                item["text"] = Value::String(s.text.clone());
            }
        }
        next.push(item);
    }
    (next, changed)
}

fn normalize(raw: &Value) -> Result<Doc, String> {
    if raw.get("schemaVersion").and_then(Value::as_f64) != Some(1.0) || !raw.get("schedules").is_some_and(Value::is_array) {
        return Err("unexpected format".into());
    }
    let schedules = clean_list(&raw["schedules"])?;
    let known: HashSet<&str> = schedules.iter().map(|s| s.id.as_str()).collect();
    let mut last_triggered = Watermarks::new();
    if let Some(state) = raw.get("lastTriggered").and_then(Value::as_object) {
        for (id, date) in state {
            let date = str_of(date);
            if known.contains(id.as_str()) && is_iso_date(&date) {
                last_triggered.insert(id.clone(), date);
            }
        }
    }
    Ok(Doc { schema_version: 1, schedules, last_triggered })
}

pub struct ScheduleStore {
    file: PathBuf,
    doc: Doc,
    warning: Option<String>,
    corrupt_kept: Option<PathBuf>,
    warning_reported: bool,
    recovered: bool,
    /// The file could not be opened, so `doc` is the backup. Nothing is saved
    /// until a later `load` succeeds.
    fallback: bool,
}

impl ScheduleStore {
    pub fn new(file: PathBuf) -> Self {
        ScheduleStore { file, doc: blank(), warning: None, corrupt_kept: None, warning_reported: false, recovered: false, fallback: false }
    }

    fn persist(&self, d: &Doc) -> std::io::Result<()> {
        if self.fallback {
            return Err(std::io::Error::other(safe_fs::UNREADABLE));
        }
        safe_fs::write_json_atomic(&self.file, d)
    }

    fn recover(&mut self, what: &str, err: &str, heal: bool) -> Doc {
        if heal && self.corrupt_kept.is_none() {
            self.corrupt_kept = safe_fs::preserve_corrupt(&self.file);
        }
        let restored = safe_fs::read_json(&safe_fs::with_suffix(&self.file, ".bak"))
            .ok()
            .and_then(|raw| normalize(&raw).ok());
        if !self.warning_reported {
            self.warning_reported = true;
            let mut w = format!("The scheduled-task file {what} ({err}).");
            if let Some(k) = &self.corrupt_kept {
                w += &format!(" A copy was kept at \"{}\".", k.display());
            }
            w += if restored.is_some() { " The last backup was restored." } else { " The list starts empty." };
            if !heal {
                w += " The original file was left untouched.";
            }
            self.warning = Some(w);
        }
        let result = restored.unwrap_or_else(blank);
        // Only replace a genuinely damaged file; a locked one is left alone.
        if heal && self.persist(&result).is_err() {
            self.recovered = true;
        }
        result
    }

    pub fn is_fallback(&self) -> bool {
        self.fallback
    }

    pub fn load(&mut self) {
        self.fallback = false;
        let text = match safe_fs::read_text(&self.file) {
            Ok(t) => t,
            Err(e) if e.is_not_found() => {
                self.doc = blank();
                return;
            }
            Err(e) => {
                self.fallback = true;
                self.doc = self.recover("could not be read", &e.to_string(), false);
                return;
            }
        };
        let parsed = safe_fs::parse_json(&text).and_then(|raw| normalize(&raw).map_err(ReadError::Parse));
        self.doc = match parsed {
            Ok(d) => d,
            Err(e) => self.recover("is damaged", &e.to_string(), !e.is_transient()),
        };
    }

    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    pub fn list(&self) -> Vec<Schedule> {
        self.doc.schedules.clone()
    }

    pub fn state(&self) -> Watermarks {
        self.doc.last_triggered.clone()
    }

    /// Saves already-cleaned schedules, keeping watermarks of the ones that remain.
    pub fn save_schedules(&mut self, schedules: Vec<Schedule>) -> std::io::Result<Vec<Schedule>> {
        let known: HashSet<&str> = schedules.iter().map(|s| s.id.as_str()).collect();
        let last_triggered = self.doc.last_triggered.iter()
            .filter(|(id, _)| known.contains(id.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let next = Doc { schema_version: 1, schedules, last_triggered };
        // After a recovery the file on disk is the damaged one; keep the good .bak.
        if !self.recovered {
            safe_fs::backup_if_valid(&self.file);
        }
        self.persist(&next)?;
        self.doc = next;
        Ok(self.list())
    }

    /// Persists only watermark changes made by the scheduler. Unknown ids are ignored.
    pub fn mark_triggered(&mut self, updates: &Watermarks) -> std::io::Result<bool> {
        let known: HashSet<String> = self.doc.schedules.iter().map(|s| s.id.clone()).collect();
        let mut changed = false;
        for (id, date) in updates {
            if !known.contains(id) || !is_iso_date(date) {
                continue;
            }
            if self.doc.last_triggered.get(id) != Some(date) {
                self.doc.last_triggered.insert(id.clone(), date.clone());
                changed = true;
            }
        }
        if changed {
            self.persist(&self.doc)?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn clean_list_validates_like_js() {
        let ok = clean_list(&json!([{ "id": "sch-1", "text": "  Pay  ", "every": "2", "unit": "weeks", "startDate": "2026-12-01" }])).unwrap();
        assert_eq!(ok[0].text, "Pay");
        assert_eq!(ok[0].every, 2);
        assert!(ok[0].enabled);
        assert!(clean_list(&json!([{ "id": "sch-1", "text": "x", "every": 0, "unit": "weeks", "startDate": "2026-12-01" }])).is_err());
        assert!(clean_list(&json!([{ "id": "sch-1", "text": "x", "every": 1, "unit": "hours", "startDate": "2026-12-01" }])).is_err());
        assert!(clean_list(&json!([{ "id": "sch-1", "text": "x", "every": 1, "unit": "days", "startDate": "2026-02-30" }])).is_err());
        let dup = json!({ "id": "sch-1", "text": "x", "every": 1, "unit": "days", "startDate": "2026-02-03" });
        assert!(clean_list(&json!([dup.clone(), dup])).is_err());
    }

    #[test]
    fn reconcile_renames_drops_and_keeps_history() {
        let saved = clean_list(&json!([{ "id": "sch-a", "text": "New name", "every": 1, "unit": "days", "startDate": "2026-12-01" }])).unwrap();
        let items = vec![
            json!({ "id": "1", "text": "Old name", "completed": false, "scheduleId": "sch-a", "occurrenceDate": "2026-12-18" }),
            json!({ "id": "2", "text": "Old name", "completed": true, "scheduleId": "sch-a", "occurrenceDate": "2026-12-17" }),
            json!({ "id": "3", "text": "Gone", "completed": false, "scheduleId": "sch-gone", "occurrenceDate": "2026-12-18" }),
            json!({ "id": "4", "text": "Gone done", "completed": true, "scheduleId": "sch-gone", "occurrenceDate": "2026-12-10" }),
            json!({ "id": "5", "text": "Plain", "completed": false }),
        ];
        let (next, changed) = reconcile_todos(items, &saved);
        assert!(changed);
        let ids: Vec<&str> = next.iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["1", "2", "4", "5"], "pending instance of a removed schedule is dropped");
        assert_eq!(next[0]["text"], "New name", "pending instance follows the rename");
        assert_eq!(next[1]["text"], "Old name", "completed history keeps its text");
        assert_eq!(next[3]["text"], "Plain");
    }

    #[test]
    fn reconcile_reports_no_change() {
        let saved = clean_list(&json!([{ "id": "sch-a", "text": "Same", "every": 1, "unit": "days", "startDate": "2026-12-01" }])).unwrap();
        let items = vec![
            json!({ "id": "1", "text": "Same", "completed": false, "scheduleId": "sch-a", "occurrenceDate": "2026-12-18" }),
            json!({ "id": "2", "text": "Plain", "completed": false }),
        ];
        let (next, changed) = reconcile_todos(items.clone(), &saved);
        assert!(!changed);
        assert_eq!(next, items);
    }

    #[test]
    fn damaged_file_is_preserved_and_backup_restored() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("schedules.json");
        let good = json!({ "schemaVersion": 1, "schedules": [{ "id": "sch-1", "text": "x", "every": 1, "unit": "days", "startDate": "2026-02-03", "enabled": true }], "lastTriggered": { "sch-1": "2026-02-04", "gone": "2026-01-01" } });
        fs::write(safe_fs::with_suffix(&f, ".bak"), good.to_string()).unwrap();
        fs::write(&f, "{damaged").unwrap();
        let mut s = ScheduleStore::new(f.clone());
        s.load();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.state().len(), 1, "unknown watermark dropped");
        let w = s.take_warning().unwrap();
        assert!(w.contains("is damaged") && w.contains("The last backup was restored."), "{w}");
        assert!(fs::read_dir(dir.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains(".corrupt-")));
        // The healed file is valid again.
        assert!(safe_fs::read_json(&f).is_ok());
    }

    #[test]
    fn save_and_mark_triggered() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("schedules.json");
        let mut s = ScheduleStore::new(f.clone());
        s.load();
        let list = clean_list(&json!([{ "id": "sch-1", "text": "x", "every": 1, "unit": "days", "startDate": "2026-02-03" }])).unwrap();
        s.save_schedules(list).unwrap();
        let mut up = Watermarks::new();
        up.insert("sch-1".into(), "2026-02-05".into());
        up.insert("nope".into(), "2026-02-05".into());
        assert!(s.mark_triggered(&up).unwrap());
        assert!(!s.mark_triggered(&up).unwrap());
        let mut again = ScheduleStore::new(f);
        again.load();
        assert_eq!(again.state().get("sch-1").map(String::as_str), Some("2026-02-05"));
        assert!(!again.state().contains_key("nope"));
    }
}
