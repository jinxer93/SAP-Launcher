//! Cloud sync (v0.7.0): keeps one JSON document per Supabase user in step
//! with the local data. Local files stay the working copy; sync runs on a
//! background worker:
//! - at startup (after the local data is shown), then every 10 minutes;
//! - 3 s after any save (debounced);
//! - on "Sync now";
//! - after a network failure, silently again after 5 minutes.
//!
//! Each cycle pulls the cloud document, 3-way merges it with the local data
//! against the last agreed copy (`cloud-sync.json`), applies the result
//! locally through the normal stores (validation and `.bak` included) and
//! pushes it with optimistic concurrency. Credentials never leave the machine.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Emitter, Manager};
use zeroize::Zeroizing;

use crate::cloud::{self, Account, Client, CloudError, Remote};
use crate::state::{notify_todos, refresh_and_notify, report_warnings, todos_payload, AppState, Inner};
use crate::storage::safe_fs;

const DEBOUNCE: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_secs(5 * 60);
const PERIODIC: Duration = Duration::from_secs(10 * 60);
const APP: &str = "sap-launcher";
const DOC_SCHEMA: u64 = 1;
/// Fields that never count as a change of a tile or to-do: positions are
/// merged separately, and the credential label is only a hint.
const TILE_IGNORE: &[&str] = &["order", "credentialLabel"];
const TODO_IGNORE: &[&str] = &["order"];

// ---------------------------------------------------------------- preferences

/// What this PC syncs. Unticked categories stay on this PC only.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub tiles: bool,
    pub tile_order: bool,
    pub todos: bool,
    pub schedules: bool,
    pub display: bool,
    pub sap_path: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        // Tile order and screen settings usually differ per PC; the SAP path is the
        // same org-wide install path (a remote path missing here is never applied).
        Prefs { tiles: true, tile_order: false, todos: true, schedules: true, display: false, sap_path: true }
    }
}

impl Prefs {
    /// Base-copy keys of categories that `next` syncs and `self` did not.
    /// Their base is dropped, so the first merge is a union (nothing is
    /// treated as deleted).
    fn newly_enabled(&self, next: &Prefs) -> Vec<&'static str> {
        let mut out = Vec::new();
        if next.tiles && !self.tiles {
            out.push("launchers");
        }
        if next.todos && !self.todos {
            out.push("todos");
        }
        if next.schedules && !self.schedules {
            out.push("schedules");
        }
        if next.display && !self.display {
            out.push("display");
        }
        if next.sap_path && !self.sap_path {
            out.push("sapshcutPath");
        }
        out
    }
}

/// How the first sync treats data that exists on both sides.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Union of both; when both changed an item, the cloud wins.
    Merge,
    /// Replace this PC's synced data with the cloud copy.
    Cloud,
    /// Replace the cloud copy with this PC's data.
    Local,
}

// ---------------------------------------------------------------- pure merge

fn id_of(v: &Value) -> Option<&str> {
    v.get("id").and_then(Value::as_str)
}

fn strip(v: &Value, ignore: &[&str]) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| !ignore.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()),
        other => other.clone(),
    }
}

fn same(a: &Value, b: &Value, ignore: &[&str]) -> bool {
    strip(a, ignore) == strip(b, ignore)
}

fn same_list(a: &[Value], b: &[Value], ignore: &[&str]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y, ignore))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seq {
    /// The side that reordered wins; when both did, the cloud.
    Auto,
    Local,
    Cloud,
}

/// Whether `side` changed the relative order of the items it shares with `base`.
fn reordered(side: &[&str], base: &[&str]) -> bool {
    let b: HashSet<&str> = base.iter().copied().collect();
    let s: HashSet<&str> = side.iter().copied().collect();
    let x: Vec<&str> = side.iter().copied().filter(|id| b.contains(id)).collect();
    let y: Vec<&str> = base.iter().copied().filter(|id| s.contains(id)).collect();
    x != y
}

/// Orders the merged ids: `primary`'s order first, then each remaining id
/// from `secondary` right after its nearest earlier neighbour there (or at
/// the top), so a new item keeps its place relative to the items around it.
/// With `append`, the remaining ids go at the end instead.
fn arrange(keep: &HashSet<&str>, primary: &[&str], secondary: &[&str], append: bool) -> Vec<String> {
    let mut out: Vec<String> = primary.iter().filter(|id| keep.contains(*id)).map(|s| s.to_string()).collect();
    let mut placed: HashSet<String> = out.iter().cloned().collect();
    for (i, id) in secondary.iter().enumerate() {
        if !keep.contains(id) || placed.contains(*id) {
            continue;
        }
        let pos = if append { out.len() } else { secondary[..i]
            .iter()
            .rev()
            .find_map(|p| out.iter().position(|o| o == p))
            .map_or(0, |p| p + 1) };
        out.insert(pos, id.to_string());
        placed.insert(id.to_string());
    }
    out
}

/// 3-way merge of a list of objects with an `id`, against `base` (the last
/// agreed copy; `None` = no common history, which gives a union).
/// - changed on one side → that side; changed on both → the cloud (counted as a conflict);
/// - deleted on one side and unchanged on the other → deleted; deleted on one side
///   but changed on the other → the change is kept (no silent data loss).
pub fn merge_list(base: Option<&[Value]>, local: &[Value], cloud: &[Value], ignore: &[&str], seq: Seq) -> (Vec<Value>, usize) {
    let index = |list: &[Value]| -> HashMap<String, Value> {
        list.iter().filter_map(|x| id_of(x).map(|id| (id.to_string(), x.clone()))).collect()
    };
    let base_list = base.unwrap_or(&[]);
    let (b, l, c) = (index(base_list), index(local), index(cloud));
    let mut chosen: HashMap<String, Value> = HashMap::new();
    let mut conflicts = 0;
    for (id, cv) in &c {
        let pick = match (b.get(id), l.get(id)) {
            (Some(bv), None) => (!same(cv, bv, ignore)).then(|| cv.clone()),
            (None, None) => Some(cv.clone()),
            (None, Some(lv)) => {
                if !same(cv, lv, ignore) {
                    conflicts += 1;
                }
                Some(cv.clone())
            }
            (Some(bv), Some(lv)) => {
                if same(lv, bv, ignore) {
                    Some(cv.clone())
                } else if same(cv, bv, ignore) {
                    Some(lv.clone())
                } else {
                    if !same(cv, lv, ignore) {
                        conflicts += 1;
                    }
                    Some(cv.clone())
                }
            }
        };
        if let Some(v) = pick {
            chosen.insert(id.clone(), v);
        }
    }
    for (id, lv) in &l {
        if c.contains_key(id) {
            continue;
        }
        match b.get(id) {
            Some(bv) if same(lv, bv, ignore) => {} // deleted in the cloud
            _ => {
                chosen.insert(id.clone(), lv.clone());
            }
        }
    }
    fn ids(list: &[Value]) -> Vec<&str> {
        list.iter().filter_map(id_of).collect()
    }
    let (bi, li, ci) = (ids(base_list), ids(local), ids(cloud));
    let local_first = match seq {
        Seq::Local => true,
        Seq::Cloud => false,
        Seq::Auto => reordered(&li, &bi) && !reordered(&ci, &bi),
    };
    let keep: HashSet<&str> = chosen.keys().map(String::as_str).collect();
    // A forced local order (tile order kept on this PC) appends items new from the cloud.
    let order = if local_first { arrange(&keep, &li, &ci, seq == Seq::Local) } else { arrange(&keep, &ci, &li, false) };
    let mut chosen = chosen;
    (order.iter().filter_map(|id| chosen.remove(id)).collect(), conflicts)
}

/// Two PCs sweeping while apart can each add the same occurrence of a
/// schedule; keep one (the completed copy if either is completed).
pub fn collapse_instances(items: Vec<Value>) -> Vec<Value> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Value> = Vec::with_capacity(items.len());
    for x in items {
        let key = match (x.get("scheduleId").and_then(Value::as_str), x.get("occurrenceDate").and_then(Value::as_str)) {
            (Some(s), Some(d)) => Some(format!("{s}|{d}")),
            _ => None,
        };
        if let Some(k) = key {
            if let Some(&i) = seen.get(&k) {
                let done = |v: &Value| v.get("completed") == Some(&Value::Bool(true));
                if done(&x) && !done(&out[i]) {
                    out[i] = x;
                }
                continue;
            }
            seen.insert(k, out.len());
        }
        out.push(x);
    }
    out
}

fn merge_value(base: Option<&Value>, local: &Value, cloud: &Value) -> Value {
    if cloud.is_null() || local == cloud {
        return local.clone();
    }
    match base {
        Some(b) if b == local => cloud.clone(),
        Some(b) if b == cloud => local.clone(),
        _ => cloud.clone(),
    }
}

fn list<'a>(doc: &'a Value, key: &str) -> &'a [Value] {
    doc.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn base_list<'a>(base: Option<&'a Value>, key: &str) -> Option<&'a [Value]> {
    base.and_then(|b| b.get(key)).and_then(Value::as_array).map(Vec::as_slice)
}

fn setting<'a>(doc: &'a Value, key: &str) -> &'a Value {
    doc.get("settings").and_then(|s| s.get(key)).unwrap_or(&Value::Null)
}

fn renumber(items: &mut [Value], from: u64) {
    for (i, x) in items.iter_mut().enumerate() {
        if let Some(o) = x.as_object_mut() {
            o.insert("order".into(), json!(i as u64 + from));
        }
    }
}

pub struct Outcome {
    /// The new local view (same shape as `build_view`).
    pub apply: Value,
    /// The document to store in the cloud.
    pub push: Value,
    pub conflicts: usize,
}

/// Merges the local view with the cloud document. `base` is the last agreed
/// document (`None` or a missing/null category = no common history).
/// `path_ok` tells whether a SAP shortcut path exists on this PC.
pub fn merge(base: Option<&Value>, local: &Value, cloud: Option<&Value>, prefs: &Prefs, path_ok: &dyn Fn(&str) -> bool) -> Outcome {
    let empty = json!({});
    let cloud_doc = cloud.unwrap_or(&empty);
    let mut conflicts = 0;

    // Tiles. With tile order kept local, this PC applies its own order and
    // leaves the cloud's order as it was.
    let (apply_tiles, push_tiles) = if prefs.tiles {
        let (b, l, c) = (base_list(base, "launchers"), list(local, "launchers"), list(cloud_doc, "launchers"));
        let (apply_seq, push_seq) = if prefs.tile_order { (Seq::Auto, Seq::Auto) } else { (Seq::Local, Seq::Cloud) };
        let (mut apply, n) = merge_list(b, l, c, TILE_IGNORE, apply_seq);
        conflicts += n;
        let mut push = if apply_seq == push_seq { apply.clone() } else { merge_list(b, l, c, TILE_IGNORE, push_seq).0 };
        // The credential label is a hint for linking a tile on another PC:
        // keep the cloud's, fill it from this PC when the cloud has none.
        let labels = |list: &[Value]| -> HashMap<String, Value> {
            list.iter().filter_map(|x| Some((id_of(x)?.to_string(), x.get("credentialLabel").cloned().unwrap_or(Value::Null)))).collect()
        };
        let (ll, cl) = (labels(l), labels(c));
        for x in push.iter_mut() {
            let id = id_of(x).unwrap_or("").to_string();
            let label = cl.get(&id).filter(|v| !v.is_null()).or_else(|| ll.get(&id)).cloned().unwrap_or(Value::Null);
            x["credentialLabel"] = label;
        }
        renumber(&mut apply, 1);
        renumber(&mut push, 1);
        (apply, push)
    } else {
        (list(local, "launchers").to_vec(), list(cloud_doc, "launchers").to_vec())
    };

    let (apply_todos, push_todos) = if prefs.todos {
        let (merged, n) = merge_list(base_list(base, "todos"), list(local, "todos"), list(cloud_doc, "todos"), TODO_IGNORE, Seq::Auto);
        conflicts += n;
        let mut merged = collapse_instances(merged);
        renumber(&mut merged, 0);
        (merged.clone(), merged)
    } else {
        (list(local, "todos").to_vec(), list(cloud_doc, "todos").to_vec())
    };

    let (apply_sched, push_sched, apply_lt, push_lt) = if prefs.schedules {
        let (merged, n) = merge_list(base_list(base, "schedules"), list(local, "schedules"), list(cloud_doc, "schedules"), &[], Seq::Auto);
        conflicts += n;
        // The later watermark wins, so no PC recreates an occurrence another already added.
        let mut lt = Map::new();
        for doc in [local, cloud_doc] {
            for (k, v) in doc.get("lastTriggered").and_then(Value::as_object).into_iter().flatten() {
                let newer = match (lt.get(k).and_then(Value::as_str), v.as_str()) {
                    (Some(cur), Some(new)) => new > cur,
                    (None, Some(_)) => true,
                    _ => false,
                };
                if newer && merged.iter().any(|s| id_of(s) == Some(k.as_str())) {
                    lt.insert(k.clone(), v.clone());
                }
            }
        }
        let lt = Value::Object(lt);
        (merged.clone(), merged, lt.clone(), lt)
    } else {
        let lt = |d: &Value| d.get("lastTriggered").cloned().unwrap_or_else(|| json!({}));
        (list(local, "schedules").to_vec(), list(cloud_doc, "schedules").to_vec(), lt(local), lt(cloud_doc))
    };

    let base_setting = |key: &str| base.and_then(|b| b.get("settings")).and_then(|s| s.get(key)).filter(|v| !v.is_null());
    let (apply_display, push_display) = if prefs.display {
        let r = merge_value(base_setting("display"), setting(local, "display"), setting(cloud_doc, "display"));
        (r.clone(), r)
    } else {
        (setting(local, "display").clone(), setting(cloud_doc, "display").clone())
    };
    let (apply_path, push_path) = if prefs.sap_path {
        let local_path = setting(local, "sapshcutPath");
        let r = merge_value(base_setting("sapshcutPath"), local_path, setting(cloud_doc, "sapshcutPath"));
        // A path that does not exist here is not applied, and not pushed back over either.
        if &r != local_path && !r.as_str().is_some_and(path_ok) {
            (local_path.clone(), r)
        } else {
            (r.clone(), r)
        }
    } else {
        (setting(local, "sapshcutPath").clone(), setting(cloud_doc, "sapshcutPath").clone())
    };

    let doc = |tiles, display, path, todos, sched, lt| {
        json!({
            "app": APP, "schemaVersion": DOC_SCHEMA,
            "launchers": tiles,
            "settings": { "sapshcutPath": path, "display": display },
            "todos": todos, "schedules": sched, "lastTriggered": lt,
        })
    };
    Outcome {
        apply: doc(apply_tiles, apply_display, apply_path, apply_todos, apply_sched, apply_lt),
        push: doc(push_tiles, push_display, push_path, push_todos, push_sched, push_lt),
        conflicts,
    }
}

/// Which parts of the local view `apply` would change.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub config: bool,
    pub todos: bool,
    pub schedules: bool,
}

impl Changes {
    pub fn any(&self) -> bool {
        self.config || self.todos || self.schedules
    }

    /// Whether anything shown in Settings changed. An open Settings page must
    /// then reload: saving its old list would delete what just arrived.
    pub fn settings_page(&self) -> bool {
        self.config || self.schedules
    }
}

pub fn changes(local: &Value, apply: &Value) -> Changes {
    // Positions are compared through the list order, not the order numbers.
    let tiles = !same_list(list(local, "launchers"), list(apply, "launchers"), TILE_IGNORE);
    Changes {
        config: tiles || local.get("settings") != apply.get("settings"),
        todos: !same_list(list(local, "todos"), list(apply, "todos"), TODO_IGNORE),
        schedules: list(local, "schedules") != list(apply, "schedules") || local.get("lastTriggered") != apply.get("lastTriggered"),
    }
}

/// Rejects a cloud document this version cannot apply safely.
pub fn validate_doc(doc: &Value) -> Result<(), String> {
    if doc.get("app").and_then(Value::as_str) != Some(APP) {
        return Err("The cloud copy is not SAP Launcher data".into());
    }
    match doc.get("schemaVersion").and_then(Value::as_u64) {
        Some(DOC_SCHEMA) => {}
        Some(v) if v > DOC_SCHEMA => return Err("The cloud copy was saved by a newer SAP Launcher. Update this PC".into()),
        _ => return Err("The cloud copy has an unknown format".into()),
    }
    let launchers = doc.get("launchers").filter(|v| v.is_array()).ok_or("The cloud copy has no tile list")?;
    let display = setting(doc, "display");
    crate::config::validate(&json!({
        "schemaVersion": 2, "sapshcutPath": "x",
        "display": if display.is_null() { json!({}) } else { display.clone() },
        "launchers": launchers,
    }))
    .map_err(|e| format!("The cloud copy has an invalid tile or screen setting ({e})"))?;
    let path = setting(doc, "sapshcutPath");
    if !(path.is_null() || path.as_str().is_some_and(|s| !s.trim().is_empty())) {
        return Err("The cloud copy has an invalid SAP shortcut path".into());
    }
    let todos = doc.get("todos").and_then(Value::as_array).ok_or("The cloud copy has no to-do list")?;
    if todos.len() > 1000 || !todos.iter().all(|x| id_of(x).is_some() && x.get("text").is_some_and(Value::is_string)) {
        return Err("The cloud copy has invalid to-dos".into());
    }
    crate::schedules::clean_list(doc.get("schedules").unwrap_or(&Value::Null))
        .map_err(|e| format!("The cloud copy has invalid scheduled tasks ({e})"))?;
    if !doc.get("lastTriggered").is_none_or(|v| v.is_object() || v.is_null()) {
        return Err("The cloud copy has invalid scheduled-task state".into());
    }
    Ok(())
}

// ---------------------------------------------------------------- local view

/// The local data in the synced document's shape (all categories). Fails when
/// a file cannot be opened: merging its backup would look like local edits.
pub fn build_view(inner: &mut Inner) -> Result<Value, String> {
    let mut todos = inner.todos.read_current()?;
    if inner.settings_fallback() {
        return Err(safe_fs::UNREADABLE.into());
    }
    let labels: HashMap<String, String> = inner.creds.list().into_iter().map(|c| (c.id, c.label)).collect();
    let mut tiles = inner.config.launchers.clone();
    tiles.sort_by(|a, b| a.order_f64().total_cmp(&b.order_f64()));
    let tiles: Vec<Value> = tiles
        .iter()
        .enumerate()
        .map(|(i, x)| {
            json!({
                "id": x.id, "label": x.label, "group": x.group, "system": x.system, "client": x.client,
                "guiParm": x.gui_parm, "transaction": x.transaction, "accent": x.accent,
                "order": i + 1, "enabled": x.enabled,
                "credentialLabel": x.credential_id.as_ref().and_then(|id| labels.get(id)),
            })
        })
        .collect();
    renumber(&mut todos, 0);
    Ok(json!({
        "app": APP, "schemaVersion": DOC_SCHEMA,
        "launchers": tiles,
        "settings": { "sapshcutPath": inner.config.sapshcut_path, "display": inner.config.display },
        "todos": todos,
        "schedules": inner.schedules.list(),
        "lastTriggered": inner.schedules.state(),
    }))
}

/// Writes a merged view to the local stores. Returns whether tiles,
/// settings or schedules changed, and the `todos:changed` payload when to-dos did.
fn apply_view(inner: &mut Inner, local: &Value, view: &Value) -> Result<(bool, Option<Value>), String> {
    let ch = changes(local, view);
    if ch.config {
        let creds = inner.creds.list();
        let current: HashMap<&str, Option<String>> = inner.config.launchers.iter().map(|x| (x.id.as_str(), x.credential_id.clone())).collect();
        let launchers: Vec<Value> = list(view, "launchers")
            .iter()
            .map(|t| {
                let mut t = t.clone();
                let id = id_of(&t).unwrap_or("").to_string();
                let label = t.get("credentialLabel").and_then(Value::as_str).map(str::to_string);
                // Credential links are per PC: keep this PC's link, or link a tile
                // new to this PC to the local credential with the same label.
                let cred = current.get(id.as_str()).cloned().flatten()
                    .or_else(|| label.and_then(|l| creds.iter().find(|c| c.label == l).map(|c| c.id.clone())));
                if let Some(o) = t.as_object_mut() {
                    o.remove("credentialLabel");
                    o.insert("credentialId".into(), json!(cred));
                }
                t
            })
            .collect();
        let display = setting(view, "display");
        inner.save_config(&json!({
            "schemaVersion": 2,
            "sapshcutPath": setting(view, "sapshcutPath"),
            "display": if display.is_null() { json!(inner.config.display) } else { display.clone() },
            "launchers": launchers,
        }))?;
    }
    if ch.schedules {
        let saved = crate::schedules::clean_list(view.get("schedules").unwrap_or(&Value::Null))?;
        let saved = inner.schedules.save_schedules(saved).map_err(|e| e.to_string())?;
        inner.recent_added.retain(|(_, x)| saved.iter().any(|s| x["scheduleId"].as_str() == Some(s.id.as_str())));
        let marks: crate::scheduler::Watermarks = view.get("lastTriggered").and_then(Value::as_object).into_iter().flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect();
        inner.schedules.mark_triggered(&marks).map_err(|e| e.to_string())?;
    }
    let mut todos_changed = false;
    if ch.todos {
        let before: HashSet<String> = inner.todos.read_current()?.iter().filter_map(|x| id_of(x).map(str::to_string)).collect();
        let saved = inner.todos.save(list(view, "todos"))?;
        let added: Vec<Value> = saved.iter().filter(|x| id_of(x).is_some_and(|id| !before.contains(id))).cloned().collect();
        // Like sweep additions: a renderer save based on an older list must not drop them.
        inner.record_added(&added);
        todos_changed = true;
    }
    if ch.schedules {
        let (next, changed) = crate::schedules::reconcile_todos(inner.todos.read_current()?, &inner.schedules.list());
        if changed {
            inner.todos.save(&next)?;
            todos_changed = true;
        }
    }
    let payload = todos_changed.then(|| {
        let mut p = todos_payload(inner, &[]);
        p["cloud"] = json!(true);
        p
    });
    Ok((ch.settings_page(), payload))
}

// ---------------------------------------------------------------- files

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountFile {
    supabase_url: String,
    publishable_key: String,
    email: String,
    /// DPAPI-encrypted, base64.
    password_enc: String,
    #[serde(default)]
    prefs: Prefs,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct SyncState {
    revision: u64,
    base: Option<Value>,
    first: Option<Mode>,
    last_ok: Option<String>,
    /// The preferences `base` was agreed under. A category enabled since then
    /// has no usable base (see `Prefs::newly_enabled`). Kept in the file, so
    /// it also works when the app restarts before the next successful sync.
    prefs: Option<Prefs>,
    /// The account `base` belongs to (see `account_key`).
    account: Option<String>,
}

impl SyncState {
    /// Drops the base of categories enabled since it was agreed.
    fn adopt_prefs(&mut self, prefs: &Prefs) {
        let reset = self.prefs.map(|p| p.newly_enabled(prefs)).unwrap_or_default();
        self.prefs = Some(*prefs);
        let Some(base) = self.base.as_mut() else { return };
        for key in reset {
            match key {
                "display" | "sapshcutPath" => {
                    if let Some(s) = base.get_mut("settings").and_then(Value::as_object_mut) {
                        s.insert(key.into(), Value::Null);
                    }
                }
                k => base[k] = Value::Null,
            }
        }
    }
}

fn account_key(a: &Account) -> String {
    format!("{}|{}", a.supabase_url, a.email.to_lowercase())
}

fn account_path(dir: &Path) -> PathBuf {
    dir.join("cloud.local.json")
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join("cloud-sync.json")
}

fn load_account(dir: &Path) -> Option<(Account, Prefs)> {
    let f = account_path(dir);
    if !f.exists() {
        return None;
    }
    let parsed = safe_fs::read_json(&f).map_err(|e| e.to_string())
        .and_then(|v| serde_json::from_value::<AccountFile>(v).map_err(|e| e.to_string()))
        .and_then(|a| {
            let raw = B64.decode(&a.password_enc).map_err(|e| e.to_string())?;
            let plain = Zeroizing::new(crate::dpapi::unprotect(&raw)?);
            let password = Zeroizing::new(String::from_utf8(plain.to_vec()).map_err(|e| e.to_string())?);
            Ok((Account { supabase_url: a.supabase_url, publishable_key: a.publishable_key, email: a.email, password }, a.prefs))
        });
    match parsed {
        Ok(x) => Some(x),
        Err(e) => {
            crate::applog::warn(&format!("Cloud sync is off: cloud.local.json could not be read ({e})"));
            None
        }
    }
}

fn save_account(dir: &Path, a: &Account, prefs: &Prefs) -> Result<(), String> {
    let enc = crate::dpapi::protect(a.password.as_bytes())?;
    let file = AccountFile {
        supabase_url: a.supabase_url.clone(),
        publishable_key: a.publishable_key.clone(),
        email: a.email.clone(),
        password_enc: B64.encode(enc),
        prefs: *prefs,
    };
    safe_fs::write_json_atomic(&account_path(dir), &file).map_err(|e| e.to_string())
}

fn load_state(dir: &Path) -> SyncState {
    safe_fs::read_json(&state_path(dir)).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// The state for `a`. A base agreed with another account is never used:
/// without a base the merge is a union, which deletes nothing.
fn load_state_for(dir: &Path, a: &Account) -> SyncState {
    let s = load_state(dir);
    let key = account_key(a);
    if s.account.as_ref().is_some_and(|k| *k != key) {
        return SyncState { account: Some(key), ..SyncState::default() };
    }
    SyncState { account: Some(key), ..s }
}

fn write_state(dir: &Path, s: &SyncState) -> Result<(), String> {
    safe_fs::write_json_atomic(&state_path(dir), s).map_err(|e| e.to_string())
}

fn save_state(dir: &Path, s: &SyncState) {
    if let Err(e) = write_state(dir, s) {
        crate::applog::warn(&format!("Could not save cloud sync state: {e}"));
    }
}

/// Stores a newly set up account. The state goes first: if only one file gets
/// written, its account does not match and `load_state_for` ignores it.
fn store_setup(dir: &Path, a: &Account, prefs: &Prefs, first: Option<Mode>) -> Result<(), String> {
    write_state(dir, &SyncState { first, prefs: Some(*prefs), account: Some(account_key(a)), ..SyncState::default() })?;
    save_account(dir, a, prefs)
}

// ---------------------------------------------------------------- worker

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// off | syncing | ok | offline | error
    pub state: &'static str,
    pub last_ok: Option<String>,
    pub message: String,
    pub email: Option<String>,
}

struct Shared {
    account: Option<Account>,
    prefs: Prefs,
    generation: u64,
    status: Status,
    dirty: bool,
    dirty_since: Option<Instant>,
    wake: bool,
    next_try: Option<Instant>,
    last_cycle: Option<Instant>,
}

pub struct SyncHandle {
    dir: PathBuf,
    shared: Mutex<Shared>,
    cv: Condvar,
}

impl SyncHandle {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn status(&self) -> Status {
        self.lock().status.clone()
    }

    /// `{ email, supabaseUrl, publishableKey, prefs }` for Settings (never the password).
    /// The publishable key is public by design (it only identifies the project).
    pub fn settings(&self) -> Value {
        let s = self.lock();
        let a = s.account.as_ref();
        json!({
            "email": a.map(|a| a.email.clone()),
            "supabaseUrl": a.map(|a| a.supabase_url.clone()),
            "publishableKey": a.map(|a| a.publishable_key.clone()),
            "prefs": s.prefs,
        })
    }

    /// False once the account was changed or sync was turned off.
    fn is_current(&self, generation: u64) -> bool {
        self.lock().generation == generation
    }
}

fn off_status() -> Status {
    Status { state: "off", last_ok: None, message: "Not set up".into(), email: None }
}

/// Loads the account (if any) and starts the worker. Call after the app state is managed.
pub fn start(app: &AppHandle, dir: PathBuf) {
    let loaded = load_account(&dir);
    let last_ok = loaded.as_ref().and_then(|(a, prefs)| {
        let mut state = load_state_for(&dir, a);
        if state.prefs.is_none() && state.base.is_some() {
            // Written before v0.7.3: record the preferences before they can change.
            state.prefs = Some(*prefs);
            save_state(&dir, &state);
        }
        state.last_ok
    });
    let status = match &loaded {
        Some((a, _)) => Status { state: "syncing", last_ok, message: "Connecting…".into(), email: Some(a.email.clone()) },
        None => off_status(),
    };
    let (account, prefs) = match loaded {
        Some((a, p)) => (Some(a), p),
        None => (None, Prefs::default()),
    };
    app.manage(SyncHandle {
        dir,
        shared: Mutex::new(Shared {
            account,
            prefs,
            generation: 0,
            status,
            dirty: false,
            dirty_since: None,
            wake: false,
            next_try: None,
            last_cycle: None,
        }),
        cv: Condvar::new(),
    });
    let app = app.clone();
    std::thread::spawn(move || worker(app));
}

/// Local data changed: push after the debounce (or at the next retry).
pub fn mark_dirty(app: &AppHandle) {
    if let Some(h) = app.try_state::<SyncHandle>() {
        let mut s = h.lock();
        if s.account.is_none() {
            return;
        }
        s.dirty = true;
        s.dirty_since = Some(Instant::now());
        h.cv.notify_all();
    }
}

pub fn sync_now(app: &AppHandle) -> Status {
    let h = app.state::<SyncHandle>();
    let mut s = h.lock();
    if s.account.is_some() {
        s.wake = true;
        s.next_try = None;
        h.cv.notify_all();
    }
    s.status.clone()
}

/// Saves this PC's sync preferences (from Save settings).
pub fn save_prefs(app: &AppHandle, prefs: Prefs) -> Result<(), String> {
    let h = app.state::<SyncHandle>();
    let mut s = h.lock();
    let Some(account) = s.account.clone() else { return Ok(()) };
    if s.prefs == prefs {
        return Ok(());
    }
    save_account(&h.dir, &account, &prefs)?;
    s.prefs = prefs;
    s.wake = true;
    h.cv.notify_all();
    Ok(())
}

pub fn disable(app: &AppHandle) {
    let h = app.state::<SyncHandle>();
    {
        let mut s = h.lock();
        s.account = None;
        s.generation += 1;
        s.dirty = false;
        s.status = off_status();
        let _ = std::fs::remove_file(account_path(&h.dir));
        let _ = std::fs::remove_file(state_path(&h.dir));
    }
    let _ = app.emit("sync:status", h.status());
}

/// Input of "Set up sync…". An empty password keeps the stored one when the
/// URL and email are unchanged.
pub struct SetupInput {
    pub supabase_url: String,
    pub publishable_key: String,
    pub email: String,
    pub password: Zeroizing<String>,
    pub mode: Option<Mode>,
}

/// Tests the account and stores it. When the cloud already holds data and no
/// `mode` was chosen, nothing is stored and `{needsChoice, device, updatedAt}`
/// is returned so the user can pick Merge / Use cloud copy / Use this PC's copy.
pub fn setup(app: &AppHandle, input: SetupInput) -> Result<Value, String> {
    let url = cloud::normalize_url(&input.supabase_url)?;
    let key = input.publishable_key.trim().to_string();
    let email = input.email.trim().to_string();
    if key.is_empty() {
        return Err("Enter the key".into());
    }
    if !email.contains('@') {
        return Err("Enter the account email".into());
    }
    let h = app.state::<SyncHandle>();
    let password = if input.password.is_empty() {
        let s = h.lock();
        match &s.account {
            Some(a) if a.supabase_url == url && a.email.eq_ignore_ascii_case(&email) => a.password.clone(),
            _ => return Err("Enter the password".into()),
        }
    } else {
        input.password
    };
    let account = Account { supabase_url: url, publishable_key: key, email, password };
    let mut client = Client::new(account.clone());
    let remote = client.pull().map_err(|e| match e {
        CloudError::Offline(m) => format!("Could not reach the cloud: {m}"),
        other => other.to_string(),
    })?;
    if let Some(r) = &remote {
        validate_doc(&r.doc)?;
        if input.mode.is_none() {
            return Ok(json!({ "needsChoice": true, "device": r.device, "updatedAt": r.updated_at }));
        }
    }
    let first = remote.is_some().then(|| input.mode.unwrap_or(Mode::Merge));
    {
        // Held while writing, so a sync that is still running cannot save its old state on top.
        let mut s = h.lock();
        store_setup(&h.dir, &account, &s.prefs, first)?;
        s.status = Status { state: "syncing", last_ok: None, message: "Connecting…".into(), email: Some(account.email.clone()) };
        s.account = Some(account);
        s.generation += 1;
        s.wake = true;
        s.next_try = None;
        h.cv.notify_all();
    }
    let _ = app.emit("sync:status", h.status());
    Ok(json!({ "ok": true }))
}

struct Job {
    account: Account,
    prefs: Prefs,
    generation: u64,
    was_dirty: bool,
}

fn next_job(h: &SyncHandle) -> Job {
    let mut s = h.lock();
    loop {
        if let Some(account) = s.account.clone() {
            let now = Instant::now();
            let retry_ok = s.next_try.is_none_or(|t| now >= t);
            let debounced = s.dirty_since.map(|t| t + DEBOUNCE);
            let due = s.wake
                || (s.dirty && retry_ok && debounced.is_none_or(|t| now >= t))
                || s.next_try.is_some_and(|t| now >= t)
                || (s.next_try.is_none() && s.last_cycle.is_none_or(|t| now >= t + PERIODIC));
            if due {
                let was_dirty = s.dirty;
                s.wake = false;
                s.dirty = false;
                s.dirty_since = None;
                s.next_try = None;
                s.last_cycle = Some(now);
                return Job {
                    account,
                    prefs: s.prefs,
                    generation: s.generation,
                    was_dirty,
                };
            }
            let mut deadlines = Vec::new();
            match s.next_try {
                Some(t) => deadlines.push(t),
                None => {
                    deadlines.push(s.last_cycle.map_or(now, |t| t + PERIODIC));
                    if s.dirty {
                        deadlines.push(debounced.unwrap_or(now));
                    }
                }
            }
            let until = deadlines.into_iter().min().unwrap_or(now);
            let wait = until.saturating_duration_since(now).max(Duration::from_millis(50));
            s = h.cv.wait_timeout(s, wait).unwrap_or_else(|p| p.into_inner()).0;
        } else {
            s = h.cv.wait(s).unwrap_or_else(|p| p.into_inner());
        }
    }
}

fn device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into()).chars().take(64).collect()
}

fn worker(app: AppHandle) {
    let h = app.state::<SyncHandle>();
    let mut client: Option<(u64, Client)> = None;
    let mut state = SyncState::default();
    loop {
        let Job { account, prefs, generation, was_dirty } = next_job(&h);
        if client.as_ref().is_none_or(|(g, _)| *g != generation) {
            state = load_state_for(&h.dir, &account);
            client = Some((generation, Client::new(account)));
        }
        state.adopt_prefs(&prefs);
        let status = {
            let mut s = h.lock();
            if s.generation != generation {
                continue;
            }
            s.status.state = "syncing";
            s.status.message = "Syncing…".into();
            s.status.clone()
        };
        let _ = app.emit("sync:status", status);
        let (_, c) = client.as_mut().expect("client was just set");
        let result = cycle(&app, c, &prefs, &mut state, &|| h.is_current(generation));
        let mut s = h.lock();
        if s.generation != generation {
            continue; // the account changed or sync was turned off meanwhile
        }
        match result {
            Ok(Cycle::Done { conflicts }) => {
                let now = crate::now_iso();
                state.last_ok = Some(now.clone());
                save_state(&h.dir, &state);
                s.status.state = "ok";
                s.status.message = if conflicts > 0 {
                    format!("{conflicts} item(s) were changed on both PCs; the cloud copy was kept")
                } else {
                    String::new()
                };
                s.status.last_ok = Some(now);
            }
            Ok(Cycle::Retry) => {
                // Local data changed during the round trip: run again now.
                s.wake = true;
                s.dirty |= was_dirty;
                s.status.state = "ok";
            }
            Err(e) => {
                crate::applog::warn(&format!("Cloud sync failed: {e}"));
                s.dirty |= was_dirty;
                s.next_try = Some(Instant::now() + RETRY);
                let (state_name, msg) = match &e {
                    CloudError::Offline(m) => ("offline", format!("Offline ({m}) · retrying in 5 min")),
                    CloudError::Auth(m) => ("error", format!("Sync error: {m}")),
                    CloudError::Server(m) => ("error", format!("Sync error: {m}")),
                };
                s.status.state = state_name;
                s.status.message = msg;
            }
        }
        let status = s.status.clone();
        drop(s);
        let _ = app.emit("sync:status", status);
    }
}

enum Cycle {
    Done { conflicts: usize },
    Retry,
}

fn snapshot(app: &AppHandle) -> Result<Value, CloudError> {
    let st = app.state::<AppState>();
    let mut inner = st.lock();
    refresh_and_notify(app, &mut inner);
    let v = build_view(&mut inner);
    report_warnings(app, &mut inner);
    v.map_err(|_| CloudError::Offline("a data file on this PC is in use".into()))
}

/// One pull, merge, apply and push. `current` turns false when the account is
/// changed or sync is turned off; nothing is applied or pushed after that (the
/// worker discards the result). The worker saves `state`.
fn cycle(app: &AppHandle, client: &mut Client, prefs: &Prefs, state: &mut SyncState, current: &dyn Fn() -> bool) -> Result<Cycle, CloudError> {
    let path_ok = |p: &str| crate::launch::check_sap_path(p).ok;
    for _ in 0..3 {
        let local = snapshot(app)?;
        let remote: Option<Remote> = client.pull()?;
        if let Some(r) = &remote {
            validate_doc(&r.doc).map_err(CloudError::Server)?;
        }
        let cloud_doc = remote.as_ref().map(|r| &r.doc);
        let base = match state.first {
            Some(Mode::Cloud) => Some(local.clone()),
            Some(Mode::Local) => cloud_doc.cloned(),
            Some(Mode::Merge) => None,
            None => state.base.clone(),
        };
        let out = merge(base.as_ref(), &local, cloud_doc, prefs, &path_ok);
        if changes(&local, &out.apply).any() {
            let st = app.state::<AppState>();
            let mut inner = st.lock();
            if !current() || build_view(&mut inner).ok().as_ref() != Some(&local) {
                return Ok(Cycle::Retry);
            }
            let applied = apply_view(&mut inner, &local, &out.apply);
            let sweep = inner.run_sweep();
            report_warnings(app, &mut inner);
            drop(inner);
            let (settings_changed, todos) = applied.map_err(|e| CloudError::Server(format!("Could not apply the cloud copy ({e})")))?;
            if settings_changed {
                let _ = app.emit("launchers:changed", ());
            }
            if let Some(mut p) = sweep {
                // The sweep's list also carries the cloud's edits.
                if todos.is_some() {
                    p["cloud"] = json!(true);
                }
                notify_todos(app, p);
                mark_dirty(app); // push the new instances in the next cycle
            } else if let Some(p) = todos {
                notify_todos(app, p);
            }
        }
        let needs_push = cloud_doc != Some(&out.push);
        if needs_push {
            if !current() {
                return Ok(Cycle::Retry);
            }
            let expected = remote.as_ref().map_or(0, |r| r.revision);
            match client.push(expected, &out.push, &device_name())? {
                Some(rev) => {
                    state.revision = rev;
                    state.base = Some(out.push);
                }
                None => continue, // another PC pushed first: pull and merge again
            }
        } else if let Some(r) = remote {
            state.revision = r.revision;
            state.base = Some(r.doc);
        }
        state.first = None;
        return Ok(Cycle::Done { conflicts: out.conflicts });
    }
    Err(CloudError::Offline("The cloud copy kept changing".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, label: &str) -> Value {
        json!({ "id": id, "label": label, "order": 0 })
    }
    fn ids(v: &[Value]) -> Vec<&str> {
        v.iter().map(|x| id_of(x).unwrap()).collect()
    }
    fn label<'a>(v: &'a [Value], id: &str) -> &'a str {
        v.iter().find(|x| id_of(x) == Some(id)).unwrap()["label"].as_str().unwrap()
    }

    #[test]
    fn one_sided_changes_adds_and_deletes() {
        let base = vec![t("a", "A"), t("b", "B"), t("c", "C"), t("d", "D")];
        let local = vec![t("a", "A local"), t("b", "B"), t("d", "D"), t("l", "new local")]; // edit a, delete c, add l
        let cloud = vec![t("a", "A"), t("b", "B cloud"), t("c", "C"), t("x", "new cloud")]; // edit b, delete d, add x
        let (m, conflicts) = merge_list(Some(&base), &local, &cloud, TILE_IGNORE, Seq::Auto);
        assert_eq!(conflicts, 0);
        assert_eq!(ids(&m), ["a", "b", "l", "x"], "l keeps its place after b");
        assert_eq!(label(&m, "a"), "A local");
        assert_eq!(label(&m, "b"), "B cloud");
    }

    #[test]
    fn both_changed_cloud_wins_and_change_beats_delete() {
        let base = vec![t("a", "A"), t("b", "B"), t("c", "C")];
        let local = vec![t("a", "A local"), t("c", "C local")]; // b deleted locally
        let cloud = vec![t("a", "A cloud"), t("b", "B cloud")]; // c deleted in cloud
        let (m, conflicts) = merge_list(Some(&base), &local, &cloud, TILE_IGNORE, Seq::Auto);
        assert_eq!(conflicts, 1);
        assert_eq!(label(&m, "a"), "A cloud");
        assert_eq!(label(&m, "b"), "B cloud", "cloud edit survives a local delete");
        assert_eq!(label(&m, "c"), "C local", "local edit survives a cloud delete");
    }

    #[test]
    fn no_base_is_a_union() {
        let (m, _) = merge_list(None, &[t("a", "A"), t("l", "L")], &[t("a", "A2"), t("c", "C")], TILE_IGNORE, Seq::Auto);
        assert_eq!(ids(&m), ["a", "l", "c"]);
        assert_eq!(label(&m, "a"), "A2");
    }

    #[test]
    fn reorder_on_one_side_wins_and_new_items_keep_their_neighbours() {
        let base = vec![t("a", "A"), t("b", "B"), t("c", "C")];
        let local = vec![t("c", "C"), t("a", "A"), t("b", "B")];
        let cloud = vec![t("a", "A"), t("n", "N"), t("b", "B"), t("c", "C")];
        let (m, _) = merge_list(Some(&base), &local, &cloud, TILE_IGNORE, Seq::Auto);
        assert_eq!(ids(&m), ["c", "a", "n", "b"]);
        // Order-only differences are not edits.
        let mut moved = base.clone();
        moved[0]["order"] = json!(9);
        assert!(same(&moved[0], &base[0], TILE_IGNORE));
        // Forced local or cloud sequence.
        assert_eq!(ids(&merge_list(Some(&base), &local, &cloud, TILE_IGNORE, Seq::Cloud).0), ["a", "n", "b", "c"]);
        let new_top = vec![t("s", "S"), t("a", "A"), t("b", "B"), t("c", "C")];
        assert_eq!(ids(&merge_list(Some(&base), &new_top, &base, TODO_IGNORE, Seq::Auto).0), ["s", "a", "b", "c"]);
    }

    #[test]
    fn duplicate_instances_collapse_to_the_completed_one() {
        let items = vec![
            json!({ "id": "1", "text": "Pay", "completed": false, "scheduleId": "sch-a", "occurrenceDate": "2026-12-18" }),
            json!({ "id": "2", "text": "Plain", "completed": false }),
            json!({ "id": "3", "text": "Pay", "completed": true, "scheduleId": "sch-a", "occurrenceDate": "2026-12-18" }),
        ];
        let out = collapse_instances(items);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["id"], "3");
    }

    fn view(tiles: Vec<Value>, todos: Vec<Value>, path: &str) -> Value {
        // Order numbers as build_view writes them.
        let (mut tiles, mut todos) = (tiles, todos);
        renumber(&mut tiles, 1);
        renumber(&mut todos, 0);
        json!({ "app": APP, "schemaVersion": 1, "launchers": tiles,
                "settings": { "sapshcutPath": path, "display": { "screenWidth": null, "screenHeight": null, "uiScale": 100 } },
                "todos": todos, "schedules": [], "lastTriggered": {} })
    }

    #[test]
    fn local_only_categories_are_neither_applied_nor_pushed() {
        let prefs = Prefs { todos: false, tile_order: false, sap_path: false, ..Prefs::default() };
        let local = view(vec![t("b", "B"), t("a", "A")], vec![json!({ "id": "1", "text": "mine" })], "C:\\here.exe");
        let cloud = view(vec![t("a", "A"), t("b", "B"), t("c", "C")], vec![json!({ "id": "9", "text": "theirs" })], "C:\\there.exe");
        let base = view(vec![t("a", "A"), t("b", "B")], vec![], "C:\\there.exe");
        let out = merge(Some(&base), &local, Some(&cloud), &prefs, &|_| true);
        assert_eq!(ids(list(&out.apply, "launchers")), ["b", "a", "c"], "local tile order applied, cloud-only tile appended");
        assert_eq!(ids(list(&out.push, "launchers")), ["a", "b", "c"], "cloud tile order kept");
        assert_eq!(list(&out.apply, "todos")[0]["text"], "mine");
        assert_eq!(list(&out.push, "todos")[0]["text"], "theirs");
        assert_eq!(setting(&out.apply, "sapshcutPath"), "C:\\here.exe", "SAP path kept local when unticked");
        assert_eq!(setting(&out.push, "sapshcutPath"), "C:\\there.exe");
    }

    #[test]
    fn remote_sap_path_missing_here_is_not_applied_or_overwritten() {
        let prefs = Prefs { sap_path: true, ..Prefs::default() };
        let base = view(vec![], vec![], "C:\\old.exe");
        let local = view(vec![], vec![], "C:\\old.exe");
        let cloud = view(vec![], vec![], "D:\\other.exe");
        let out = merge(Some(&base), &local, Some(&cloud), &prefs, &|p| p.starts_with("C:"));
        assert_eq!(setting(&out.apply, "sapshcutPath"), "C:\\old.exe");
        assert_eq!(setting(&out.push, "sapshcutPath"), "D:\\other.exe");
        assert_eq!(Some(&out.push), Some(&cloud), "nothing to push");
    }

    #[test]
    fn first_push_and_steady_state() {
        let prefs = Prefs::default();
        let local = view(vec![t("a", "A")], vec![json!({ "id": "1", "text": "x", "order": 0 })], "C:\\s.exe");
        let out = merge(None, &local, None, &prefs, &|_| true);
        assert!(!changes(&local, &out.apply).any());
        assert_eq!(list(&out.push, "launchers").len(), 1);
        assert_eq!(setting(&out.push, "sapshcutPath"), "C:\\s.exe", "the SAP path syncs by default");
        assert!(setting(&out.push, "display").is_null(), "screen settings stay local by default");
        // Next cycle with nothing changed: no apply, no push.
        let again = merge(Some(&out.push), &local, Some(&out.push), &prefs, &|_| true);
        assert!(!changes(&local, &again.apply).any());
        assert_eq!(again.push, out.push);
    }

    #[test]
    fn credential_label_is_a_hint_not_a_change() {
        let prefs = Prefs::default();
        let mut lt = t("a", "A");
        lt["credentialLabel"] = json!("Dev (mine)");
        let mut ct = t("a", "A");
        ct["credentialLabel"] = json!("DEV");
        let local = view(vec![lt], vec![], "C:\\s.exe");
        let cloud = view(vec![ct], vec![], "C:\\s.exe");
        let out = merge(Some(&cloud), &local, Some(&cloud), &prefs, &|_| true);
        assert!(!changes(&local, &out.apply).any());
        assert_eq!(out.push, cloud, "no ping-pong between PCs with different labels");
    }

    #[test]
    fn last_triggered_takes_the_later_date() {
        let prefs = Prefs::default();
        let s = json!({ "id": "sch-a", "text": "x", "every": 1, "unit": "days", "startDate": "2026-12-01", "enabled": true });
        let mut local = view(vec![], vec![], "C:\\s.exe");
        local["schedules"] = json!([s.clone()]);
        local["lastTriggered"] = json!({ "sch-a": "2026-12-20" });
        let mut cloud = local.clone();
        cloud["lastTriggered"] = json!({ "sch-a": "2026-12-18" });
        let out = merge(Some(&cloud), &local, Some(&cloud), &prefs, &|_| true);
        assert_eq!(out.push["lastTriggered"]["sch-a"], "2026-12-20");
    }

    #[test]
    fn invalid_cloud_docs_are_rejected() {
        let good = view(vec![json!({ "id": "a1", "label": "A", "system": "RP1", "client": "500", "order": 1, "enabled": true })], vec![], "C:\\s.exe");
        assert!(validate_doc(&good).is_ok(), "{:?}", validate_doc(&good));
        let mut newer = good.clone();
        newer["schemaVersion"] = json!(2);
        assert!(validate_doc(&newer).unwrap_err().contains("newer"));
        let mut bad_tile = good.clone();
        bad_tile["launchers"][0]["system"] = json!("rp1");
        assert!(validate_doc(&bad_tile).is_err());
        let mut bad_todos = good.clone();
        bad_todos["todos"] = json!([{ "text": "no id" }]);
        assert!(validate_doc(&bad_todos).is_err());
        assert!(validate_doc(&json!({ "app": "other" })).is_err());
    }

    #[test]
    fn defaults_keep_tile_order_and_screen_local_and_sync_the_sap_path() {
        let p = Prefs::default();
        assert!(p.tiles && p.todos && p.schedules && p.sap_path);
        assert!(!p.tile_order && !p.display);
    }

    #[test]
    fn newly_enabled_categories_reset_their_base() {
        let a = Prefs::default();
        let b = Prefs { display: true, todos: false, ..a };
        assert_eq!(a.newly_enabled(&b), ["display"]);
    }

    fn account(email: &str) -> Account {
        Account { supabase_url: "https://x.supabase.co".into(), publishable_key: "k".into(), email: email.into(), password: Zeroizing::new("p".into()) }
    }

    #[test]
    fn category_enabled_before_a_restart_does_not_delete_cloud_items() {
        let dir = tempfile::tempdir().unwrap();
        let a = account("a@example.com");
        let off = Prefs { todos: false, ..Prefs::default() };
        let on = Prefs::default();
        let cloud = view(vec![], vec![json!({ "id": "c1", "text": "cloud only" })], "C:\\s.exe");
        let local = view(vec![], vec![json!({ "id": "d1", "text": "local only" })], "C:\\s.exe");
        // Last sync with to-dos off: the base holds the cloud's to-dos.
        save_state(dir.path(), &SyncState { base: Some(cloud.clone()), prefs: Some(off), account: Some(account_key(&a)), ..SyncState::default() });
        // To-dos ticked while offline, then the app restarts: only the file is left.
        let mut s = load_state_for(dir.path(), &a);
        s.adopt_prefs(&on);
        let out = merge(s.base.as_ref(), &local, Some(&cloud), &on, &|_| true);
        let mut got = ids(list(&out.push, "todos"));
        got.sort();
        assert_eq!(got, ["c1", "d1"]);
        // Without a change of preferences the base is kept, so deletions still sync.
        let mut s = load_state_for(dir.path(), &a);
        s.adopt_prefs(&off);
        assert_eq!(s.base, Some(cloud));
    }

    #[test]
    fn base_of_another_account_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let old = SyncState { base: Some(json!({ "todos": [] })), last_ok: Some("x".into()), account: Some(account_key(&account("a@example.com"))), ..SyncState::default() };
        save_state(dir.path(), &old);
        assert!(load_state_for(dir.path(), &account("A@example.com")).base.is_some());
        let s = load_state_for(dir.path(), &account("b@example.com"));
        assert!(s.base.is_none() && s.first.is_none() && s.last_ok.is_none());
        // A file from before v0.7.3 has no account and is still used.
        std::fs::write(state_path(dir.path()), r#"{"revision":3,"base":{"todos":[]},"first":null,"lastOk":"x"}"#).unwrap();
        assert!(load_state_for(dir.path(), &account("b@example.com")).base.is_some());
    }

    #[cfg(windows)]
    #[test]
    fn first_sync_choice_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        save_state(dir.path(), &SyncState { base: Some(json!({ "todos": [] })), ..SyncState::default() });
        let a = account("new@example.com");
        store_setup(dir.path(), &a, &Prefs::default(), Some(Mode::Cloud)).unwrap();
        let (loaded, _) = load_account(dir.path()).unwrap();
        let s = load_state_for(dir.path(), &loaded);
        assert_eq!(s.first, Some(Mode::Cloud));
        assert!(s.base.is_none(), "the old account's base is gone");
    }

    #[test]
    fn schedule_only_change_reloads_settings() {
        let dir = tempfile::tempdir().unwrap();
        let (mut inner, _) = crate::load_state(dir.path()).unwrap();
        let local = build_view(&mut inner).unwrap();
        let mut remote = local.clone();
        remote["schedules"] = json!([{ "id": "sch-a", "text": "x", "every": 1, "unit": "days", "startDate": "2099-01-01", "enabled": true }]);
        let (settings_changed, todos) = apply_view(&mut inner, &local, &remote).unwrap();
        assert!(settings_changed && todos.is_none());
        assert_eq!(inner.schedules.list().len(), 1);
    }

    /// Live check against the configured account (Settings › Cloud sync on
    /// this PC). Read-only plus a deliberately stale push, which must be
    /// reported as a conflict and change nothing.
    /// Run with `cargo test -- --ignored cloud_live`.
    #[test]
    #[ignore]
    fn cloud_live_pull_and_stale_push_conflict() {
        let Some(appdata) = std::env::var_os("APPDATA") else { return };
        let dir = PathBuf::from(appdata).join("SAP-Launcher");
        let Some((account, _)) = load_account(&dir) else {
            eprintln!("skipped: cloud sync is not set up on this PC");
            return;
        };
        let mut client = Client::new(account);
        let remote = client.pull().expect("pull");
        let rev = remote.as_ref().map_or(0, |r| r.revision);
        if let Some(r) = &remote {
            validate_doc(&r.doc).expect("cloud doc is valid");
        }
        let doc = json!({ "app": APP, "schemaVersion": 1, "launchers": [], "todos": [], "schedules": [] });
        assert_eq!(client.push(rev + 1000, &doc, "test").expect("push"), None, "stale revision is a conflict");
        let after = client.pull().expect("pull").map_or(0, |r| r.revision);
        assert_eq!(after, rev, "nothing was written");
    }
}
