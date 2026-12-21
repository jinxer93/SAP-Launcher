//! SAP Launcher Dashboard: Tauri backend.

pub mod applog;
pub mod cloud;
mod commands;
pub mod config;
pub mod credentials;
pub mod dpapi;
pub mod electron_import;
pub mod http;
pub mod launch;
pub mod schedule_date;
pub mod scheduler;
pub mod schedules;
mod state;
pub mod storage;
mod sync;
pub mod todos;
pub mod util;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use state::{notify_todos, report_warnings, AppState, Inner};

const SWEEP_EVERY: Duration = Duration::from_secs(10 * 60);

/// Current UTC time as an ISO-8601 string with milliseconds, like JS `toISOString()`.
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Messages shown once the window is visible.
pub(crate) struct StartupNotices {
    pub(crate) imported: Option<String>,
    pub(crate) warnings: Vec<String>,
}

fn fatal(message: &str) -> ! {
    #[cfg(windows)]
    unsafe {
        use windows::core::HSTRING;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        MessageBoxW(None, &HSTRING::from(message), &HSTRING::from("SAP Launcher could not start"), MB_ICONERROR | MB_OK);
    }
    applog::warn(&format!("SAP Launcher could not start: {message}"));
    std::process::exit(1);
}

/// Loads every store, collecting recovery warnings (mirrors app.whenReady in main.js).
fn load_state(dir: &Path) -> Result<(Inner, StartupNotices), String> {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| dir.parent().map(Path::to_path_buf));
    let imported = appdata.and_then(|a| electron_import::run(dir, &a));

    let mut warnings = Vec::new();
    let mut creds = credentials::CredentialStore::new(dir.join("credentials.enc.json"));
    let ids = creds.ids();
    warnings.extend(creds.take_warning());

    let config_file = dir.join("launchers.json");
    let loaded = config::load(&config_file, &ids)?;
    warnings.extend(loaded.warning);

    let mut todos = todos::TodoStore::new(dir.join("todos.json"));
    todos.read();
    warnings.extend(todos.take_warning());

    let mut schedules = schedules::ScheduleStore::new(dir.join("schedules.json"));
    schedules.load();
    warnings.extend(schedules.take_warning());

    let mut inner = Inner { config_file, config: loaded.config, todos, schedules, creds, todo_rev: 0, recent_added: Vec::new() };
    inner.run_sweep();
    Ok((inner, StartupNotices { imported, warnings }))
}

pub(crate) fn show_notices(app: &AppHandle, notices: StartupNotices) {
    if notices.imported.is_none() && notices.warnings.is_empty() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(msg) = notices.imported {
            app.dialog().message(msg).title("Data imported").kind(MessageDialogKind::Info).blocking_show();
        }
        if !notices.warnings.is_empty() {
            // A damaged file is recovered automatically; tell the user where the copy went.
            let msg = format!("SAP Launcher found a problem with its saved data.\n\n{}", notices.warnings.join("\n\n"));
            app.dialog().message(msg).title("Saved data was recovered").kind(MessageDialogKind::Warning).blocking_show();
        }
    });
}

fn start_sweep_timer(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(SWEEP_EVERY);
        let state = app.state::<AppState>();
        let mut inner = state.lock();
        if let Some(p) = inner.run_sweep() {
            notify_todos(&app, p);
            sync::mark_dirty(&app);
        }
        report_warnings(&app, &mut inner);
    });
}

pub fn run() {
    // Startup notices are shown once both the state is loaded (setup) and the
    // page has finished loading; whichever happens last shows them.
    static PAGE_LOADED: AtomicBool = AtomicBool::new(false);
    static NOTICES: Mutex<Option<StartupNotices>> = Mutex::new(None);

    let result = tauri::Builder::default()
        // Must be registered first: a second launch focuses the running window and exits,
        // so two processes never write the same data files.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir().unwrap_or_else(|e| fatal(&e.to_string()));
            applog::init(dir.clone());
            let (inner, startup) = load_state(&dir).unwrap_or_else(|e| fatal(&e));
            app.manage(AppState(Mutex::new(inner)));
            start_sweep_timer(app.handle().clone());
            // Local data is already loaded; the first cloud pull runs in the background.
            sync::start(app.handle(), dir.clone());
            // The window is created hidden so it does not flash at its default size.
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.maximize();
                let _ = w.show();
                let _ = w.set_focus();
            }
            let mut pending = NOTICES.lock().unwrap_or_else(|p| p.into_inner());
            if PAGE_LOADED.load(Ordering::SeqCst) {
                show_notices(app.handle(), startup);
            } else {
                *pending = Some(startup);
            }
            Ok(())
        })
        .on_page_load(|webview, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let mut pending = NOTICES.lock().unwrap_or_else(|p| p.into_inner());
            if PAGE_LOADED.swap(true, Ordering::SeqCst) {
                return;
            }
            if let Some(n) = pending.take() {
                show_notices(webview.app_handle(), n);
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_launchers,
            commands::launch,
            commands::list_todos,
            commands::list_todos_rev,
            commands::save_todos,
            commands::get_display,
            commands::get_settings,
            commands::save_settings,
            commands::check_sap_path,
            commands::pick_sap_path,
            commands::list_credentials,
            commands::save_credential,
            commands::remove_credential,
            commands::get_sync_status,
            commands::sync_now,
            commands::setup_sync,
            commands::disable_sync,
        ])
        .run(tauri::generate_context!());
    if let Err(e) = result {
        fatal(&e.to_string());
    }
}
