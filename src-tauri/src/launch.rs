//! Starts SAP GUI through sapshcut.exe (port of the sap:* handlers in main.js).

use std::path::Path;
use std::process::{Command, Stdio};

use serde::Serialize;
use zeroize::Zeroizing;

use crate::config::Launcher;
use crate::credentials::Secret;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PathCheck {
    pub ok: bool,
    pub message: String,
}

fn check(ok: bool, message: &str) -> PathCheck {
    PathCheck { ok, message: message.into() }
}

/// Validates the configured executable up front so Settings can report a bad
/// path instead of the first launch failing.
pub fn check_sap_path(p: &str) -> PathCheck {
    let value = p.trim();
    if value.is_empty() {
        return check(false, "Choose the SAP shortcut program (sapshcut.exe).");
    }
    let Ok(meta) = std::fs::metadata(value) else {
        return check(false, "File not found at that path.");
    };
    if !meta.is_file() {
        return check(false, "That path is a folder, not sapshcut.exe.");
    }
    let name = Path::new(value).file_name().map(|n| n.to_string_lossy().to_lowercase());
    if name.as_deref() != Some("sapshcut.exe") {
        return check(false, "That file is not sapshcut.exe.");
    }
    check(true, "sapshcut.exe found.")
}

/// The sapshcut argument list. Note: sapshcut requires credentials as
/// arguments, so they can be transiently visible to process-inspection tools.
pub fn build_args(item: &Launcher, c: &Secret) -> Vec<Zeroizing<String>> {
    let mut args = vec![
        Zeroizing::new("-maxgui".to_string()),
        Zeroizing::new(format!("-client={}", item.client)),
        Zeroizing::new(format!("-system={}", item.system)),
    ];
    if let Some(g) = &item.gui_parm {
        args.push(Zeroizing::new(format!("-guiparm={g}")));
    }
    if let Some(t) = &item.transaction {
        args.push(Zeroizing::new(format!("-command={t}")));
    }
    args.push(Zeroizing::new(format!("-user={}", c.username.as_str())));
    args.push(Zeroizing::new(format!("-pw={}", c.password.as_str())));
    args
}

/// Spawns sapshcut detached and returns as soon as the process has started.
pub fn spawn_sapshcut(exe: &str, args: &[Zeroizing<String>]) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.args(args.iter().map(|a| a.as_str()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    // Dropping the Child does not wait for or kill the process.
    cmd.spawn().map(drop).map_err(|e| format!("SAP launch failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Number;

    #[test]
    fn path_check_messages() {
        assert_eq!(check_sap_path("  ").message, "Choose the SAP shortcut program (sapshcut.exe).");
        assert_eq!(check_sap_path("C:\\definitely\\missing.exe").message, "File not found at that path.");
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(check_sap_path(dir.path().to_str().unwrap()).message, "That path is a folder, not sapshcut.exe.");
        let other = dir.path().join("notepad.exe");
        std::fs::write(&other, "").unwrap();
        assert_eq!(check_sap_path(other.to_str().unwrap()).message, "That file is not sapshcut.exe.");
        let good = dir.path().join("SAPSHCUT.EXE");
        std::fs::write(&good, "").unwrap();
        assert!(check_sap_path(good.to_str().unwrap()).ok);
    }

    #[test]
    fn args_match_electron_order() {
        let item = Launcher {
            id: "a".into(), label: "A".into(), group: "g".into(), system: "RP1".into(), client: "500".into(),
            gui_parm: Some("/H/1.2.3.4/S/3201".into()), transaction: Some("ZPRA".into()), credential_id: None,
            accent: "red".into(), order: Number::from(1), enabled: true,
        };
        let c = Secret { username: Zeroizing::new("me".into()), password: Zeroizing::new("p w".into()) };
        let a: Vec<String> = build_args(&item, &c).iter().map(|s| s.to_string()).collect();
        assert_eq!(a, ["-maxgui", "-client=500", "-system=RP1", "-guiparm=/H/1.2.3.4/S/3201", "-command=ZPRA", "-user=me", "-pw=p w"]);
    }
}
