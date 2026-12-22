//! Tauri commands: one per IPC channel of the Electron version (see ui/bridge.js).
//!
//! Commands are `async` so Tauri runs them on its thread pool instead of the
//! main (UI) thread; file IO and DPAPI calls then never freeze the window.
//! Borrowed `State` in an async command requires a `Result` return type.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::credentials::PublicCredential;
use crate::launch::{self, PathCheck};
use crate::schedules;
use crate::state::{notify_todos, refresh_and_notify, report_warnings, todos_payload, AppState, Inner};
use crate::storage::safe_fs::UNREADABLE;
use crate::sync::{self, SyncHandle};
use crate::util::{str_of, str_or_empty};

type R<T> = Result<T, String>;

/// Runs `f` with the state locked (after retrying files that were locked), then reports any data recovery that
/// happened while it ran (also when `f` failed).
fn with_inner<T>(app: &AppHandle, state: &State<'_, AppState>, f: impl FnOnce(&mut Inner) -> R<T>) -> R<T> {
    let mut inner = state.lock();
    refresh_and_notify(app, &mut inner);
    let result = f(&mut inner);
    report_warnings(app, &mut inner);
    result
}

#[tauri::command]
pub async fn list_launchers(app: AppHandle, state: State<'_, AppState>) -> R<Vec<Value>> {
    with_inner(&app, &state, |inner| Ok(inner.public_tiles()))
}

#[tauri::command]
pub async fn launch(app: AppHandle, state: State<'_, AppState>, id: String) -> R<Value> {
    let (exe, args, label) = with_inner(&app, &state, |inner| {
        let item = inner.config.launchers.iter().find(|x| x.id == id && x.enabled).cloned().ok_or("Unknown launcher")?;
        let exe = inner.config.sapshcut_path.clone();
        if !Path::new(&exe).exists() {
            return Err("sapshcut.exe was not found at the configured path. Check Settings.".into());
        }
        let cred_id = item.credential_id.clone().ok_or_else(|| format!("Select a credential for \"{}\" in Settings", item.label))?;
        let secret = inner.creds.load(&cred_id)?
            .ok_or_else(|| format!("The credential selected for \"{}\" no longer exists", item.label))?;
        // Never start SAP without a login.
        if secret.username.is_empty() || secret.password.is_empty() {
            return Err(format!(
                "The credential selected for \"{}\" has no user ID or password. Enter it again in Settings",
                item.label
            ));
        }
        Ok((exe, launch::build_args(&item, &secret), item.label))
    })?;
    // Secrets are zeroized when `args` and `secret` drop.
    launch::spawn_sapshcut(&exe, &args)?;
    Ok(json!({ "ok": true, "label": label }))
}

/// Sweeps, then returns the to-do list and the revision the list corresponds to; the
/// bridge sends it back with `save_todos` (see `Inner::merge_unseen`).
#[tauri::command]
pub async fn list_todos_rev(app: AppHandle, state: State<'_, AppState>) -> R<Value> {
    with_inner(&app, &state, |inner| {
        if let Some(payload) = inner.run_sweep() {
            notify_todos(&app, payload);
            sync::mark_dirty(&app);
        }
        let items = inner.todos_for_ui();
        Ok(json!({ "items": items, "rev": inner.todo_rev }))
    })
}

#[tauri::command]
pub async fn save_todos(app: AppHandle, state: State<'_, AppState>, items: Value, rev: Option<u64>) -> R<Vec<Value>> {
    let items = items.as_array().ok_or("Invalid to-do data")?;
    let saved = with_inner(&app, &state, |inner| {
        inner.check_todo_save(rev)?;
        let items = inner.merge_unseen(items, rev);
        inner.todos.save(&items)
    })?;
    sync::mark_dirty(&app);
    Ok(saved)
}

#[tauri::command]
pub async fn get_display(state: State<'_, AppState>) -> R<Value> {
    Ok(json!(state.lock().config.display))
}

#[tauri::command]
pub async fn get_settings(app: AppHandle, state: State<'_, AppState>) -> R<Value> {
    with_inner(&app, &state, |inner| {
        inner.settings_stale = inner.settings_fallback();
        Ok(json!({
            "sapshcutPath": inner.config.sapshcut_path,
            "display": inner.config.display,
            "launchers": inner.config.launchers,
            "credentials": inner.creds.list(),
            "schedules": inner.schedules.list(),
            "sync": app.state::<SyncHandle>().settings(),
        }))
    })
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, state: State<'_, AppState>, d: Value) -> R<Value> {
    let prefs = match d.get("syncPrefs") {
        Some(p) if p.is_object() => Some(serde_json::from_value::<sync::Prefs>(p.clone()).map_err(|_| "Invalid sync settings")?),
        _ => None,
    };
    let result = with_inner(&app, &state, |inner| {
        // Never save over a file whose current contents are unknown.
        inner.creds.check_readable()?;
        inner.todos.read_current()?;
        if inner.settings_fallback() {
            return Err(UNREADABLE.into());
        }
        if inner.settings_stale {
            return Err("Settings were opened while a data file was in use, so they may be out of date. Close and reopen Settings, then make the change again.".into());
        }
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
            // Never put back an instance of a schedule that was just removed.
            inner.recent_added.retain(|(_, x)| saved.iter().any(|s| x["scheduleId"].as_str() == Some(s.id.as_str())));
            let (next, changed) = schedules::reconcile_todos(inner.todos.read_current()?, &saved);
            todos_changed = changed;
            if todos_changed {
                inner.todos.save(&next)?;
            }
        }
        if let Some(payload) = inner.run_sweep() {
            notify_todos(&app, payload);
        } else if todos_changed {
            let payload = todos_payload(inner, &[]);
            notify_todos(&app, payload);
        }
        Ok(json!({ "display": inner.config.display, "todos": inner.todos.read_current().ok() }))
    })?;
    if let Some(p) = prefs {
        sync::save_prefs(&app, p)?;
    }
    sync::mark_dirty(&app);
    Ok(result)
}

#[tauri::command]
pub async fn check_sap_path(p: Option<Value>) -> R<PathCheck> {
    Ok(launch::check_sap_path(&str_or_empty(p.as_ref())))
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
pub async fn save_credential(app: AppHandle, state: State<'_, AppState>, d: Value) -> R<Vec<PublicCredential>> {
    with_inner(&app, &state, |inner| {
        inner.creds.save(&d)?;
        Ok(inner.creds.list())
    })
}

#[tauri::command]
pub async fn remove_credential(app: AppHandle, state: State<'_, AppState>, id: String) -> R<Vec<PublicCredential>> {
    with_inner(&app, &state, |inner| {
        inner.creds.check_readable()?;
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
    })
}

#[tauri::command]
pub async fn get_sync_status(app: AppHandle) -> R<sync::Status> {
    Ok(app.state::<SyncHandle>().status())
}

#[tauri::command]
pub async fn sync_now(app: AppHandle) -> R<sync::Status> {
    Ok(sync::sync_now(&app))
}

/// "Set up sync…": `{ supabaseUrl, publishableKey, email, password, mode }`.
/// The password is only passed on to the backend; it is never returned.
#[tauri::command]
pub async fn setup_sync(app: AppHandle, d: Value) -> R<Value> {
    let mode = match d.get("mode").and_then(Value::as_str) {
        None => None,
        Some(m) => Some(serde_json::from_value::<sync::Mode>(json!(m)).map_err(|_| "Invalid sync mode")?),
    };
    sync::setup(&app, sync::SetupInput {
        supabase_url: str_or_empty(d.get("supabaseUrl")),
        publishable_key: str_or_empty(d.get("publishableKey")),
        email: str_or_empty(d.get("email")),
        password: zeroize::Zeroizing::new(str_or_empty(d.get("password"))),
        mode,
    })
}

#[tauri::command]
pub async fn disable_sync(app: AppHandle) -> R<sync::Status> {
    sync::disable(&app);
    Ok(app.state::<SyncHandle>().status())
}
