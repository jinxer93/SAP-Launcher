//! Shared application state and the logic that several commands use.

use std::collections::HashMap;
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
}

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
    json!({ "items": inner.todos.read(), "added": texts })
}

/// Tells the renderer that the stored to-do list changed, so its in-memory
/// array stays in step with the backend.
pub fn notify_todos(app: &AppHandle, payload: Value) {
    let _ = app.emit("todos:changed", payload);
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
                eprintln!("Could not save a scheduled task: {e}");
                return None;
            }
            if let Err(e) = self.schedules.mark_triggered(&result.last_triggered) {
                eprintln!("Could not save scheduled-task state: {e}");
            }
            return Some(todos_payload(self, &result.added));
        }
        if result.advanced {
            if let Err(e) = self.schedules.mark_triggered(&result.last_triggered) {
                eprintln!("Could not save scheduled-task state: {e}");
            }
        }
        None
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

    pub fn save_config(&mut self, d: &Value) -> Result<(), String> {
        self.config = config::save(&self.config_file, d)?;
        Ok(())
    }
}
