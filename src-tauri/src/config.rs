//! Launcher configuration (port of src/main/config-service.js).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Number, Value};

use crate::storage::safe_fs::{self, ReadError};
use crate::util::{js_number, str_of, str_or_empty, trim_clip, truthy};

const SCHEMA: u32 = 2;
/// Bundled defaults, embedded so the portable build is a single exe.
/// `build.rs` picks `config/launchers.json` (private, ignored by git) or
/// `config/launchers.example.json` (public placeholders).
pub const BUNDLED: &str = include_str!(concat!(env!("OUT_DIR"), "/launchers.json"));

static CRED_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9-]{3,40}$").unwrap());
static TILE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9-]+$").unwrap());
static SYSTEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z0-9]{2,10}$").unwrap());
static CLIENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{3}$").unwrap());
static TRANSACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z0-9_/]{1,30}$").unwrap());
static GUI_PARM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/H/[A-Za-z0-9.-]+/S/[0-9]+$").unwrap());
const ACCENTS: [&str; 6] = ["red", "amber", "green", "blue", "purple", "slate"];

fn default_accent(system: &str) -> &'static str {
    match system {
        "RP1" => "red",
        "RQ1" => "amber",
        "RD1" => "green",
        _ => "slate",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Display {
    pub screen_width: Option<i64>,
    pub screen_height: Option<i64>,
    pub ui_scale: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Launcher {
    pub id: String,
    pub label: String,
    pub group: String,
    pub system: String,
    pub client: String,
    pub gui_parm: Option<String>,
    pub transaction: Option<String>,
    pub credential_id: Option<String>,
    pub accent: String,
    /// Kept as a JSON number so whole numbers are written as `1`, not `1.0`.
    pub order: Number,
    pub enabled: bool,
}

impl Launcher {
    pub fn order_f64(&self) -> f64 {
        self.order.as_f64().unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub schema_version: u32,
    pub sapshcut_path: String,
    pub display: Display,
    pub launchers: Vec<Launcher>,
}

fn int_or_null(v: Option<&Value>, min: i64, max: i64, name: &str) -> Result<Option<i64>, String> {
    match v {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s.is_empty() => return Ok(None),
        _ => {}
    }
    match js_number(v) {
        Some(n) if n.fract() == 0.0 && n >= min as f64 && n <= max as f64 => Ok(Some(n as i64)),
        _ => Err(format!("{name} must be a whole number between {min} and {max}")),
    }
}

fn clean_display(d: Option<&Value>) -> Result<Display, String> {
    let empty = Value::Object(Map::new());
    let d = match d {
        Some(v) if v.is_object() => v,
        _ => &empty,
    };
    let w = int_or_null(d.get("screenWidth"), 640, 16384, "Screen width")?;
    let h = int_or_null(d.get("screenHeight"), 360, 16384, "Screen height")?;
    if w.is_none() != h.is_none() {
        return Err("Enter both screen width and height, or leave both empty".into());
    }
    let u = int_or_null(d.get("uiScale"), 50, 200, "UI scale")?.unwrap_or(100);
    Ok(Display { screen_width: w, screen_height: h, ui_scale: u })
}

fn clean_launcher(x: &Value, seen: &mut HashSet<String>) -> Result<Launcher, String> {
    let id = x.get("id").map(str_of).unwrap_or_default();
    if !TILE_ID.is_match(&id) || seen.contains(&id) {
        return Err("Invalid or duplicate tile ID".into());
    }
    seen.insert(id.clone());
    let label = trim_clip(&str_or_empty(x.get("label")), 40);
    let system = x.get("system").map(str_of).unwrap_or_default();
    let client = x.get("client").map(str_of).unwrap_or_default();
    if label.is_empty() || !SYSTEM.is_match(&system) || !CLIENT.is_match(&client) {
        return Err("Invalid tile name, system or client".into());
    }
    let transaction = Some(str_or_empty(x.get("transaction"))).filter(|s| !s.is_empty());
    if transaction.as_deref().is_some_and(|t| !TRANSACTION.is_match(t)) {
        return Err("Invalid transaction".into());
    }
    let gui_parm = Some(str_or_empty(x.get("guiParm"))).filter(|s| !s.is_empty());
    if gui_parm.as_deref().is_some_and(|g| !GUI_PARM.is_match(g)) {
        return Err("Invalid GUI parameter".into());
    }
    let group = Some(str_or_empty(x.get("group"))).filter(|s| !s.is_empty()).unwrap_or_else(|| {
        if transaction.is_some() { "SAP Transactions" } else { "SAP Clients" }.to_string()
    });
    let credential_id = Some(str_or_empty(x.get("credentialId"))).filter(|c| CRED_ID.is_match(c));
    let accent = x.get("accent").and_then(Value::as_str).filter(|a| ACCENTS.contains(a))
        .unwrap_or_else(|| default_accent(&system)).to_string();
    let order = match x.get("order") {
        Some(Value::Number(n)) => n.clone(),
        _ => Number::from(0),
    };
    Ok(Launcher {
        id,
        label,
        group,
        system,
        client,
        gui_parm,
        transaction,
        credential_id,
        accent,
        order,
        enabled: x.get("enabled").is_some_and(truthy),
    })
}

/// Validates a whole configuration document.
pub fn validate(d: &Value) -> Result<Config, String> {
    let schema_ok = d.get("schemaVersion").and_then(Value::as_f64) == Some(SCHEMA as f64);
    let launchers = d.get("launchers").and_then(Value::as_array);
    let path_ok = d.get("sapshcutPath").is_some_and(truthy);
    let (true, Some(launchers), true) = (schema_ok, launchers, path_ok) else {
        return Err("Invalid configuration".into());
    };
    let mut seen = HashSet::new();
    // Name the tile, so the user can find the bad row in Settings.
    let mut clean = |(i, x): (usize, &Value)| {
        clean_launcher(x, &mut seen).map_err(|e| match trim_clip(&str_or_empty(x.get("label")), 40) {
            label if label.is_empty() => format!("Tile {}: {e}", i + 1),
            label => format!("Tile \"{label}\": {e}"),
        })
    };
    Ok(Config {
        schema_version: SCHEMA,
        sapshcut_path: str_of(&d["sapshcutPath"]),
        display: clean_display(d.get("display"))?,
        launchers: launchers.iter().enumerate().map(&mut clean).collect::<Result<_, _>>()?,
    })
}

/// v1 -> v2: adds display settings and points each tile at the migrated
/// credential "<system>-<client>" if one exists.
fn migrate(d: &Value, credential_ids: &[String]) -> Value {
    if d.get("schemaVersion").and_then(Value::as_f64) != Some(1.0) {
        return d.clone();
    }
    let mut out = d.clone();
    out["schemaVersion"] = json!(SCHEMA);
    out["display"] = json!({ "screenWidth": null, "screenHeight": null, "uiScale": 100 });
    if let Some(list) = out.get_mut("launchers").and_then(Value::as_array_mut) {
        for x in list.iter_mut().filter_map(Value::as_object_mut) {
            let key = format!(
                "{}-{}",
                x.get("system").map(str_of).unwrap_or_else(|| "undefined".into()),
                x.get("client").map(str_of).unwrap_or_else(|| "undefined".into())
            )
            .to_lowercase();
            x.remove("credentialKey");
            let cred = if credential_ids.contains(&key) { json!(key) } else { Value::Null };
            x.insert("credentialId".into(), cred);
        }
    }
    out
}

fn is_v1(raw: &Value) -> bool {
    raw.get("schemaVersion").and_then(Value::as_f64) == Some(1.0)
}

pub struct LoadResult {
    pub config: Config,
    /// The file could not be opened, so `config` is the backup (or the
    /// defaults) and must not be saved over it.
    pub fallback: bool,
    pub warning: Option<String>,
}

fn write(f: &Path, c: &Config) -> std::io::Result<()> {
    safe_fs::backup_if_valid(f);
    safe_fs::write_json_atomic(f, c)
}

enum Source {
    File(PathBuf),
    Bundled,
}

fn recover_from(f: &Path, credential_ids: &[String], heal: bool, reason: String) -> Result<LoadResult, String> {
    let kept = if heal { safe_fs::preserve_corrupt(f) } else { None };
    let sources = [
        (Source::File(safe_fs::with_suffix(f, ".bak")), "the last good backup"),
        (Source::Bundled, "the bundled defaults"),
    ];
    for (source, name) in sources {
        let raw = match &source {
            Source::File(p) if !p.exists() => continue,
            Source::File(p) => safe_fs::read_json(p).ok(),
            Source::Bundled => serde_json::from_str::<Value>(BUNDLED).ok(),
        };
        let Some(clean) = raw.and_then(|r| validate(&migrate(&r, credential_ids)).ok()) else { continue };
        // Do not call write() here: it could replace the good backup with the damaged file.
        if heal {
            let _ = safe_fs::write_json_atomic(f, &clean);
        }
        let mut warning = format!("{reason} ");
        if let Some(k) = &kept {
            warning += &format!("A copy of the damaged file was kept at \"{}\". ", k.display());
        }
        warning += &format!("Restored {name}.");
        if !heal {
            warning += " The original file was left untouched.";
        }
        return Ok(LoadResult { config: clean, fallback: !heal, warning: Some(warning) });
    }
    let mut msg = format!("{reason} No usable backup was found.");
    if let Some(k) = &kept {
        msg += &format!(" A copy of the damaged file was kept at \"{}\".", k.display());
    }
    Err(msg)
}

/// A damaged or structurally invalid user file is copied aside, then the last
/// good backup (or the bundled defaults) is restored.
pub fn load(f: &Path, credential_ids: &[String]) -> Result<LoadResult, String> {
    if !f.exists() {
        if let Some(dir) = f.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        fs::write(f, BUNDLED).map_err(|e| e.to_string())?;
    }
    let raw = match safe_fs::read_json(f) {
        Ok(r) => r,
        Err(e) => {
            // An fs error (for example a locked file) is likely temporary: do not overwrite it.
            let transient = matches!(e, ReadError::Io(_));
            return recover_from(f, credential_ids, !transient,
                format!("The saved launcher configuration could not be read ({e})."));
        }
    };
    match validate(&migrate(&raw, credential_ids)) {
        Ok(clean) => {
            if is_v1(&raw) {
                let _ = fs::copy(f, safe_fs::with_suffix(f, ".v1.bak"));
                write(f, &clean).map_err(|e| e.to_string())?;
            }
            Ok(LoadResult { config: clean, fallback: false, warning: None })
        }
        // Valid JSON but an invalid structure is still corruption.
        Err(e) => recover_from(f, credential_ids, true,
            format!("The saved launcher configuration is invalid ({e}).")),
    }
}

pub fn save(f: &Path, d: &Value) -> Result<Config, String> {
    let clean = validate(d)?;
    write(f, &clean).map_err(|e| e.to_string())?;
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The public example, so the tests do not depend on a private `config/launchers.json`.
    fn example() -> Value {
        serde_json::from_str(include_str!("../../config/launchers.example.json")).unwrap()
    }

    #[test]
    fn bundled_defaults_validate() {
        assert!(validate(&serde_json::from_str(BUNDLED).unwrap()).is_ok(), "config/launchers.json is invalid");
    }

    #[test]
    fn public_example_shape() {
        let c = validate(&example()).unwrap();
        assert_eq!(c.launchers.len(), 3);
        let accents: Vec<&str> = c.launchers.iter().map(|x| x.accent.as_str()).collect();
        assert_eq!(accents, ["red", "amber", "green"]);
        assert!(c.launchers.iter().all(|x| x.group == "SAP Clients" && x.transaction.is_none() && x.gui_parm.is_some()));
        assert_eq!(c.display, Display { screen_width: None, screen_height: None, ui_scale: 100 }, "screen settings are automatic");
        let text = serde_json::to_string(&c).unwrap();
        assert!(text.contains("\"order\":1,"), "order stays an integer: {text}");
    }

    #[test]
    fn public_example_validates_with_placeholder_servers() {
        let c = validate(&example()).unwrap();
        assert!(c.launchers.iter().all(|x| x.gui_parm.as_deref().is_some_and(|g| g.starts_with("/H/192.0.2."))));
    }

    #[test]
    fn validation_errors() {
        let mut d = example();
        d["launchers"][0]["system"] = json!("rp1");
        assert_eq!(validate(&d).unwrap_err(), "Tile \"Production\": Invalid tile name, system or client");
        let mut d = example();
        d["launchers"][1]["label"] = json!(" ");
        assert_eq!(validate(&d).unwrap_err(), "Tile 2: Invalid tile name, system or client");
        let mut d = example();
        d["launchers"][1]["id"] = json!("rp1-production");
        assert_eq!(validate(&d).unwrap_err(), "Tile \"Quality\": Invalid or duplicate tile ID");
        let mut d = example();
        d["launchers"][0]["guiParm"] = json!("/H/host/S/x");
        assert_eq!(validate(&d).unwrap_err(), "Tile \"Production\": Invalid GUI parameter");
        let mut d = example();
        d["display"] = json!({ "screenWidth": 1920, "screenHeight": "" });
        assert_eq!(validate(&d).unwrap_err(), "Enter both screen width and height, or leave both empty");
        let mut d = example();
        d["display"] = json!({ "uiScale": 300 });
        assert_eq!(validate(&d).unwrap_err(), "UI scale must be a whole number between 50 and 200");
        let mut d = example();
        d["display"] = json!({ "screenWidth": "1920", "screenHeight": 1080, "uiScale": "" });
        assert_eq!(validate(&d).unwrap().display, Display { screen_width: Some(1920), screen_height: Some(1080), ui_scale: 100 });
    }

    #[test]
    fn v1_migration_links_credentials() {
        let v1 = json!({
            "schemaVersion": 1, "sapshcutPath": "C:\\x\\sapshcut.exe",
            "launchers": [{ "id": "a1", "label": "A", "system": "RP1", "client": "500", "credentialKey": "RP1-500", "order": 1, "enabled": true }]
        });
        let c = validate(&migrate(&v1, &["rp1-500".into()])).unwrap();
        assert_eq!(c.launchers[0].credential_id.as_deref(), Some("rp1-500"));
        assert_eq!(c.display.ui_scale, 100);
    }

    #[test]
    fn load_creates_heals_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("launchers.json");
        let r = load(&f, &[]).unwrap();
        assert!(r.warning.is_none() && f.exists());

        // Save twice so a .bak exists, then damage the file.
        let mut d = serde_json::to_value(&r.config).unwrap();
        d["launchers"][0]["label"] = json!("Prod A");
        save(&f, &d).unwrap();
        d["launchers"][0]["label"] = json!("Prod B");
        save(&f, &d).unwrap();
        fs::write(&f, "{not json").unwrap();
        let r = load(&f, &[]).unwrap();
        assert_eq!(r.config.launchers[0].label, "Prod A");
        let w = r.warning.unwrap();
        assert!(w.starts_with("The saved launcher configuration could not be read"), "{w}");
        assert!(w.contains("Restored the last good backup."), "{w}");

        // Structurally invalid with no usable backup -> bundled defaults.
        fs::remove_file(safe_fs::with_suffix(&f, ".bak")).unwrap();
        fs::write(&f, r#"{"schemaVersion":9}"#).unwrap();
        let r = load(&f, &[]).unwrap();
        assert_eq!(r.config, validate(&serde_json::from_str(BUNDLED).unwrap()).unwrap());
        assert!(r.warning.unwrap().contains("Restored the bundled defaults."));
    }
}
