//! Tauri commands: one per IPC channel of the Electron version (see ui/bridge.js).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::credentials::PublicCredential;
use crate::launch::{self, PathCheck};
use crate::schedules;
use crate::state::{notify_todos, todos_payload, AppState};
use crate::util::{str_of, str_or_empty};

type R<T> = Result<T, String>;

#[tauri::command]
pub fn list_launchers(state: State<'_, AppState>) -> Vec<Value> {
    state.lock().public_tiles()
}

#[tauri::command]
pub async fn launch(state: State<'_, AppState>, id: String) -> R<Value> {
    let (exe, args, label) = {
        let mut inner = state.lock();
        let item = inner.config.launchers.iter().find(|x| x.id == id && x.enabled).cloned().ok_or("Unknown launcher")?;
        let exe = inner.config.sapshcut_path.clone();
        if !Path::new(&exe).exists() {
            return Err("sapshcut.exe was not found at the configured path. Check Settings.".into());
        }
        let cred_id = item.credential_id.clone().ok_or_else(|| format!("Select a credential for \"{}\" in Settings", item.label))?;
        let secret = inner.creds.load(&cred_id)?
            .ok_or_else(|| format!("The credential selected for \"{}\" no longer exists", item.label))?;
        // A credential whose Electron import failed is stored empty; never start SAP with it.
        if secret.username.is_empty() || secret.password.is_empty() {
            return Err(format!(
                "The credential selected for \"{}\" has no user ID or password. Enter it again in Settings",
                item.label
            ));
        }
        (exe, launch::build_args(&item, &secret), item.label)
    };
    // Secrets are zeroized when `args` and `secret` drop.
    launch::spawn_sapshcut(&exe, &args)?;
    Ok(json!({ "ok": true, "label": label }))
}

#[tauri::command]
pub fn list_todos(app: AppHandle, state: State<'_, AppState>) -> Vec<Value> {
    let mut inner = state.lock();
    if let Some(payload) = inner.run_sweep() {
        notify_todos(&app, payload);
    }
    inner.todos.read()
}

#[tauri::command]
pub fn save_todos(state: State<'_, AppState>, items: Value) -> R<Vec<Value>> {
    let items = items.as_array().ok_or("Invalid to-do data")?;
    state.lock().todos.save(items)
}

#[tauri::command]
pub fn get_display(state: State<'_, AppState>) -> Value {
    json!(state.lock().config.display)
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Value {
    let mut inner = state.lock();
    json!({
        "sapshcutPath": inner.config.sapshcut_path,
        "display": inner.config.display,
        "launchers": inner.config.launchers,
        "credentials": inner.creds.list(),
        "schedules": inner.schedules.list(),
    })
}

#[tauri::command]
pub fn save_settings(app: AppHandle, state: State<'_, AppState>, d: Value) -> R<Value> {
    let mut inner = state.lock();
    let known: HashSet<String> = inner.creds.ids().into_iter().collect();
    for x in d.get("launchers").and_then(Value::as_array).into_iter().flatten() {
        let cred = str_or_empty(x.get("credentialId"));
        if !cred.is_empty() && !known.contains(&cred) {
            return Err(format!("Tile \"{}\" uses a credential that no longer exists", x.get("label").map(str_of).unwrap_or_default()));
        }
    }
    let sap_path = str_or_empty(d.get("sapshcutPath")).trim().to_string();
    let check = launch::check_sap_path(&sap_path);
    if !check.ok {
        return Err(format!("SAP shortcut path: {}", check.message));
    }
    // Validate schedules before writing anything so a bad row cannot leave a
    // half-saved Settings dialog.
    let schedule_input = match d.get("schedules") {
        Some(list) if list.is_array() => Some(schedules::clean_list(list)?),
        _ => None,
    };
    inner.save_config(&json!({
        "schemaVersion": 2,
        "sapshcutPath": sap_path,
        "display": d.get("display").cloned().unwrap_or(Value::Null),
        "launchers": d.get("launchers").cloned().unwrap_or(Value::Null),
    }))?;

    let mut todos_changed = false;
    if let Some(input) = schedule_input {
        let saved = inner.schedules.save_schedules(input).map_err(|e| e.to_string())?;
        let by_id: HashMap<&str, &schedules::Schedule> = saved.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut next = Vec::new();
        for mut item in inner.todos.read() {
            let sid = str_or_empty(item.get("scheduleId"));
            let done = item.get("completed").is_some_and(crate::util::truthy);
            if !sid.is_empty() && !done {
                // Removing a schedule drops its pending instance; completed history stays.
                let Some(s) = by_id.get(sid.as_str()) else {
                    todos_changed = true;
                    continue;
                };
                // Keep the visible pending task in step with a renamed schedule.
                if item.get("text").and_then(Value::as_str) != Some(s.text.as_str()) {
                    todos_changed = true;
                    item["text"] = json!(s.text);
                }
            }
            next.push(item);
        }
        if todos_changed {
            inner.todos.save(&next)?;
        }
    }
    if let Some(payload) = inner.run_sweep() {
        notify_todos(&app, payload);
    } else if todos_changed {
        let payload = todos_payload(&mut inner, &[]);
        notify_todos(&app, payload);
    }
    Ok(json!({ "display": inner.config.display, "todos": inner.todos.read() }))
}

#[tauri::command]
pub fn check_sap_path(p: Option<Value>) -> PathCheck {
    launch::check_sap_path(&str_or_empty(p.as_ref()))
}

#[tauri::command]
pub async fn pick_sap_path(app: AppHandle) -> Option<String> {
    app.dialog()
        .file()
        .set_title("Select sapshcut.exe")
        .add_filter("SAP shortcut", &["exe"])
        .blocking_pick_file()
        .and_then(|f| f.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn list_credentials(state: State<'_, AppState>) -> Vec<PublicCredential> {
    state.lock().creds.list()
}

#[tauri::command]
pub fn save_credential(state: State<'_, AppState>, d: Value) -> R<Vec<PublicCredential>> {
    let mut inner = state.lock();
    inner.creds.save(&d)?;
    Ok(inner.creds.list())
}

#[tauri::command]
pub fn remove_credential(state: State<'_, AppState>, id: String) -> R<Vec<PublicCredential>> {
    let mut inner = state.lock();
    // Unlink the tiles first: if removing the credential then fails, tiles are
    // merely unlinked instead of pointing at a credential that is gone.
    let mut cfg = inner.config.clone();
    let mut linked = false;
    for x in cfg.launchers.iter_mut().filter(|x| x.credential_id.as_deref() == Some(id.as_str())) {
        x.credential_id = None;
        linked = true;
    }
    if linked {
        inner.save_config(&json!(cfg))?;
    }
    inner.creds.remove(&id)?;
    Ok(inner.creds.list())
}
