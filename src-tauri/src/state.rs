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
    json!({ "items": inner.todos.read(), "added": texts, "rev": inner.todo_rev })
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
        crate::show_notices(app, crate::StartupNotices { imported: None, warnings });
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
        let today = chrono::Local::now().date_naive();
        let items = self.todos.read();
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
        [self.creds.take_warning(), self.todos.take_warning(), self.schedules.take_warning()]
            .into_iter()
            .flatten()
            .collect()
    }

    pub fn save_config(&mut self, d: &Value) -> Result<(), String> {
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
