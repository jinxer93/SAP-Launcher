//! Shared application state and the logic that several commands use.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use crate::config::{self, Config};
use crate::credentials::CredentialStore;
use crate::scheduler;
use crate::schedules::ScheduleStore;
use crate::todos::TodoStore;

pub struct Inner {
    pub config_file: PathBuf,
    pub config: Config,
    pub todos: TodoStore,
    pub schedules: ScheduleStore,
    pub creds: CredentialStore,
    /// Bumped each time the sweep adds instances. The renderer echoes the
    /// revision its list is based on when it saves (see `merge_unseen`).
    pub todo_rev: u64,
    /// Recent sweep additions with the revision that added them.
    pub recent_added: Vec<(u64, Value)>,
    /// launchers.json could not be opened: `config` is the backup and is not
    /// saved until `refresh` has read the real file.
    pub config_fallback: bool,
    /// The renderer was given a backup to-do list because the file could not be opened.
    pub todos_stale: bool,
    /// Saves based on an older revision than this come from such a backup list.
    pub reload_rev: u64,
    /// The Settings page was filled from a backup file.
    pub settings_stale: bool,
    pub config_warning: Option<String>,
}

/// What `Inner::refresh` could read again.
#[derive(Default)]
pub struct Refreshed {
    pub settings: bool,
    /// `todos:changed` payload with the real list.
    pub todos: Option<Value>,
}

/// How many sweep additions `merge_unseen` remembers.
const RECENT_LIMIT: usize = 50;

pub struct AppState(pub Mutex<Inner>);

impl AppState {
    pub fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock must not brick every later command.
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Payload of the `todos:changed` event.
pub fn todos_payload(inner: &mut Inner, added: &[Value]) -> Value {
    let texts: Vec<Value> = added.iter().map(|x| x["text"].clone()).collect();
    json!({ "items": inner.todos_for_ui(), "added": texts, "rev": inner.todo_rev })
}

/// Reads files again that were locked earlier and updates the renderer.
pub fn refresh_and_notify(app: &AppHandle, inner: &mut Inner) {
    let r = inner.refresh();
    if r.settings {
        let _ = app.emit("launchers:changed", ());
    }
    if let Some(p) = r.todos {
        notify_todos(app, p);
    }
}

/// Tells the renderer that the stored to-do list changed, so its in-memory
/// array stays in step with the backend.
pub fn notify_todos(app: &AppHandle, payload: Value) {
    let _ = app.emit("todos:changed", payload);
}

/// Shows the "Saved data was recovered" dialog for a store that was found
/// damaged while the app was running (startup warnings are shown by `lib.rs`).
pub fn report_warnings(app: &AppHandle, inner: &mut Inner) {
    let warnings = inner.take_warnings();
    if !warnings.is_empty() {
        crate::show_notices(app, crate::StartupNotices { warnings });
    }
}

/// See `Inner::merge_unseen`.
pub fn merge_unseen(items: &[Value], recent: &[(u64, Value)], rev: u64) -> Vec<Value> {
    let present: HashSet<&str> = items.iter().filter_map(|x| x.get("id").and_then(Value::as_str)).collect();
    // Newest first, like the sweep, which puts new instances on top.
    let unseen = recent
        .iter()
        .rev()
        .filter(|(r, x)| *r > rev && x.get("id").and_then(Value::as_str).is_some_and(|id| !present.contains(id)))
        .map(|(_, x)| x.clone());
    unseen.chain(items.iter().cloned()).collect()
}

impl Inner {
    /// Adds one instance for the latest due occurrence of each enabled schedule.
    /// Returns the event payload when instances were added.
    pub fn run_sweep(&mut self) -> Option<Value> {
        if self.schedules.is_fallback() {
            return None;
        }
        let today = chrono::Local::now().date_naive();
        let items = self.todos.read_current().ok()?;
        let result = scheduler::sweep(&self.schedules.list(), &items, &self.schedules.state(), today);
        if !result.added.is_empty() {
            if let Err(e) = self.todos.save(&result.items) {
                crate::applog::warn(&format!("Could not save a scheduled task: {e}"));
                return None;
            }
            self.record_added(&result.added);
            if let Err(e) = self.schedules.mark_triggered(&result.last_triggered) {
                crate::applog::warn(&format!("Could not save scheduled-task state: {e}"));
            }
            return Some(todos_payload(self, &result.added));
        }
        if result.advanced {
            if let Err(e) = self.schedules.mark_triggered(&result.last_triggered) {
                crate::applog::warn(&format!("Could not save scheduled-task state: {e}"));
            }
        }
        None
    }

    /// The to-do list to show; remembers when it is only the backup.
    pub fn todos_for_ui(&mut self) -> Vec<Value> {
        let items = self.todos.read();
        self.todos_stale = self.todos.is_fallback();
        items
    }

    /// Tiles, settings or schedules in memory are only the backup.
    pub fn settings_fallback(&self) -> bool {
        self.config_fallback || self.schedules.is_fallback()
    }

    /// Tries again to read files that could not be opened before.
    pub fn refresh(&mut self) -> Refreshed {
        let mut out = Refreshed::default();
        if self.config_fallback {
            let ids = self.creds.ids();
            if let Ok(r) = config::load(&self.config_file, &ids) {
                if !r.fallback {
                    self.config = r.config;
                    self.config_fallback = false;
                    self.config_warning = r.warning;
                    out.settings = true;
                }
            }
        }
        if self.schedules.is_fallback() {
            self.schedules.load();
            out.settings |= !self.schedules.is_fallback();
        }
        if self.todos_stale && self.todos.read_current().is_ok() {
            self.todo_rev += 1;
            self.reload_rev = self.todo_rev;
            let mut p = todos_payload(self, &[]);
            p["cloud"] = json!(true); // adopt the contents, not only the membership
            out.todos = Some(p);
        }
        out
    }

    /// Refuses a renderer save that is based on a backup list.
    pub fn check_todo_save(&self, rev: Option<u64>) -> Result<(), String> {
        if self.todos_stale {
            return Err(crate::storage::safe_fs::UNREADABLE.into());
        }
        if rev.is_some_and(|r| r < self.reload_rev) {
            return Err("The to-do file is readable again and the list was reloaded. Check your last change and try again.".into());
        }
        Ok(())
    }

    /// Bumps the to-do revision for items added behind the renderer's back
    /// (by the sweep or by cloud sync), so `merge_unseen` can put them back if
    /// a save based on an older list arrives.
    pub fn record_added(&mut self, added: &[Value]) {
        self.todo_rev += 1;
        self.recent_added.extend(added.iter().map(|x| (self.todo_rev, x.clone())));
        let excess = self.recent_added.len().saturating_sub(RECENT_LIMIT);
        self.recent_added.drain(..excess);
    }

    /// A renderer save based on revision `rev` cannot contain instances the
    /// sweep added after it; without this they would be overwritten on disk
    /// (and the watermark stops them from being recreated). Such instances
    /// are put back on top. Instances the renderer had already seen are not,
    /// so deleting one stays deleted. `None` (unknown revision) changes nothing.
    pub fn merge_unseen(&self, items: &[Value], rev: Option<u64>) -> Vec<Value> {
        merge_unseen(items, &self.recent_added, rev.unwrap_or(self.todo_rev))
    }

    /// Tiles sent to the renderer never include GUI parameters or credential
    /// references. The credential label is public, so it is included for the subtitle.
    pub fn public_tiles(&mut self) -> Vec<Value> {
        let labels: HashMap<String, String> = self.creds.list().into_iter().map(|c| (c.id, c.label)).collect();
        let mut tiles: Vec<_> = self.config.launchers.iter().filter(|x| x.enabled).collect();
        tiles.sort_by(|a, b| a.order_f64().total_cmp(&b.order_f64()));
        tiles
            .into_iter()
            .map(|x| {
                json!({
                    "id": x.id,
                    "label": x.label,
                    "group": x.group,
                    "system": x.system,
                    "client": x.client,
                    "transaction": x.transaction,
                    "accent": x.accent,
                    "order": x.order,
                    "enabled": x.enabled,
                    "credentialLabel": x.credential_id.as_ref().and_then(|id| labels.get(id)),
                })
            })
            .collect()
    }

    /// Drains recovery warnings raised since the last call (each store reports
    /// at most once per session).
    pub fn take_warnings(&mut self) -> Vec<String> {
        [self.config_warning.take(), self.creds.take_warning(), self.todos.take_warning(), self.schedules.take_warning()]
            .into_iter()
            .flatten()
            .collect()
    }

    pub fn save_config(&mut self, d: &Value) -> Result<(), String> {
        if self.config_fallback {
            return Err(crate::storage::safe_fs::UNREADABLE.into());
        }
        self.config = config::save(&self.config_file, d)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(id: &str) -> Value {
        json!({ "id": id, "text": id, "completed": false })
    }

    #[cfg(windows)]
    #[test]
    fn locked_files_are_shown_from_backup_but_never_overwritten() {
        use std::fs;
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let lock = |name: &str| fs::OpenOptions::new().read(true).share_mode(0).open(dir.path().join(name)).unwrap();
        let sched = |id: &str| json!({ "id": id, "text": id, "every": 1, "unit": "days", "startDate": "2099-01-01" });
        {
            let (mut inner, _) = crate::load_state(dir.path()).unwrap();
            inner.todos.save(&[todo("a1")]).unwrap();
            inner.todos.save(&[todo("a1"), todo("b2")]).unwrap();
            for list in [json!([sched("sch-1")]), json!([sched("sch-1"), sched("sch-2")])] {
                inner.schedules.save_schedules(crate::schedules::clean_list(&list).unwrap()).unwrap();
            }
            let mut cfg = json!(inner.config);
            cfg["launchers"][0]["label"] = json!("Real");
            inner.save_config(&cfg).unwrap();
        }
        let locks = [lock("todos.json"), lock("schedules.json"), lock("launchers.json")];
        let (mut inner, notices) = crate::load_state(dir.path()).unwrap();
        assert_eq!(notices.warnings.len(), 3);
        assert_eq!(inner.todos_for_ui().len(), 1, "backup list");
        assert_eq!(inner.schedules.list().len(), 1);
        assert!(inner.settings_fallback());
        assert!(inner.check_todo_save(Some(0)).is_err());
        assert!(inner.save_config(&json!(inner.config)).is_err());
        assert!(inner.schedules.save_schedules(vec![]).is_err());
        assert!(inner.run_sweep().is_none());
        assert!(inner.refresh().todos.is_none(), "still locked");

        drop(locks);
        // A save sent before the reload reaches the renderer is refused too.
        let r = inner.refresh();
        assert!(r.settings);
        assert_eq!(r.todos.unwrap()["items"].as_array().unwrap().len(), 2);
        assert!(inner.check_todo_save(Some(0)).is_err());
        assert!(inner.check_todo_save(Some(inner.todo_rev)).is_ok());
        assert_eq!(inner.schedules.list().len(), 2);
        assert_eq!(inner.config.launchers[0].label, "Real");
        assert!(!inner.settings_fallback());
    }

    #[test]
    fn merge_unseen_restores_only_instances_newer_than_the_client() {
        let recent = vec![(1, todo("a1")), (2, todo("b2")), (3, todo("c3"))];
        // The client saw revision 1 (has a1) and saves without b2 and c3.
        let saved = merge_unseen(&[todo("a1"), todo("x")], &recent, 1);
        let ids: Vec<&str> = saved.iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["c3", "b2", "a1", "x"]);
    }

    #[test]
    fn merge_unseen_keeps_deletions_of_seen_instances() {
        let recent = vec![(1, todo("a1")), (2, todo("b2"))];
        // The client is up to date and deleted a1: it must stay deleted.
        let saved = merge_unseen(&[todo("b2")], &recent, 2);
        assert_eq!(saved, vec![todo("b2")]);
        // An instance the client already has is not duplicated.
        let saved = merge_unseen(&[todo("b2")], &recent, 1);
        assert_eq!(saved, vec![todo("b2")]);
    }
}
