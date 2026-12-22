# SAP Launcher Dashboard (Rust / Tauri)
Windows 11 dashboard for SAP GUI 8.00, rewritten from Electron to Rust on Tauri 2.
The UI (`ui/`) is the same HTML, CSS and JS as the Electron version. The backend
(`src-tauri/src/`) is Rust, and the installed app is a few MB instead of about 100 MB.

## Requirements
- Rust stable, MSVC toolchain (tested with 1.88).
- Tauri CLI 2: `cargo install tauri-cli --version "~2.11" --locked`
  (2.12+ needs rustc 1.92; on a newer toolchain plain `cargo install tauri-cli --locked` works).
- WebView2 runtime, which is built into Windows 11.
- Node.js is **not** needed. It is used only to regenerate the optional test fixture.

## Run
```
cargo tauri dev
```

## Test
```
cargo test
```
`src-tauri/tests/schedule-fixture.json` holds 600 cases produced by the JS `ui/schedule-date.js`.
The Rust port must match them. Regenerate it with `node src-tauri/tests/gen-schedule-fixture.js`.

## Package
```
powershell -ExecutionPolicy Bypass -File scripts\dist.ps1
```
This produces one file in `dist\`:
- `SAP-Launcher-Setup-<ver>.exe`: per-user NSIS installer with Start menu and desktop shortcuts.
  It needs no admin rights.

The installer embeds the example servers, so it can be shared; the build stops if one of your own
servers is found in the exe. Updating an existing installation keeps its tiles and servers.

## Personal builds
The repository ships `config/launchers.example.json`: the default sapshcut path and three starter
tiles with placeholder servers (192.0.2.x). To build with your own servers:
1. Copy `config/launchers.example.json` to `config/launchers.json` (ignored by git) and enter your
   application servers, instances and clients.
2. Run `cargo tauri dev`, or `scripts\dist.ps1 -Personal` for an installer (named `...-personal`; do
   not publish it). Except for a plain `scripts\dist.ps1`, the build uses `config/launchers.json`
   when it exists and prints a warning when it falls back to the example.
   `SAP_LAUNCHER_PUBLIC=1` forces the example.

Optionally, type your name into the empty `<p></p>` under "Dashboard" in `ui/index.html` before
building; don't commit that edit.

## Layout
| Path | Purpose (Electron original) |
|---|---|
| `ui/bridge.js` | Recreates `window.dashboard` over Tauri IPC (`src/preload/preload.js`) |
| `src-tauri/src/commands.rs` | One command per old `ipcMain.handle` channel (`src/main/main.js`) |
| `src-tauri/src/config.rs` | Launcher config validation, migration, recovery (`config-service.js`) |
| `src-tauri/src/credentials.rs`, `dpapi.rs` | DPAPI-encrypted credentials (`credential-service.js`) |
| `src-tauri/src/todos.rs` | To-do storage (`storage/local-json-adapter.js`) |
| `src-tauri/src/schedules.rs`, `scheduler.rs`, `schedule_date.rs` | Scheduled tasks (`schedule-service.js`, `scheduler.js`, `shared/schedule-date.js`) |
| `src-tauri/src/storage/safe_fs.rs` | Atomic writes, `.bak`, `.corrupt-*` (`storage/safe-fs.js`) |
| `src-tauri/src/launch.rs` | sapshcut path check and launch |
| `src-tauri/src/applog.rs` | `sap-launcher.log` in the data folder |
| `src-tauri/src/cloud.rs`, `sync.rs`, `http.rs` | Cloud sync: Supabase client, 3-way merge, background worker, WinHTTP transport |
| `supabase/sap_launcher.sql` | One-time Supabase setup for cloud sync |
| `src-tauri/icons/app-icon.svg` | App icon source. Render it to `app-icon.png` (1024 px), then `cargo tauri icon` makes the other sizes; keep only the files listed in `tauri.conf.json` |

## Data
Data lives in `%APPDATA%\SAP-Launcher`. On first start, `launchers.json` is created
from the bundled defaults (see "Personal builds"): the standard sapshcut path
`C:\Program Files\SAP\FrontEnd\SAPgui\sapshcut.exe`, automatic screen settings, and one logon tile
each for Production (RP1), Quality (RQ1) and Development (RD1), client 500.

Credentials are entered in Settings and are not written to the launcher JSON file. Note: sapshcut
requires credentials as arguments, so they can be transiently visible to local process-inspection
tools. Prefer SAP Secure Login/SNC or SAP GUI SSO when available.

## Version 0.6 (Rust)
- Electron replaced by Tauri 2 (Rust + WebView2). Behaviour, file formats and messages are unchanged,
  except that credentials now use plain DPAPI (schema 3) instead of Electron safeStorage.
- Bundled defaults are embedded in the exe.

## Version 0.6.1
- Only one copy runs at a time; starting it again brings the open window to the front.
- A tile whose credential has no user ID or password (for example an Electron credential that could not
  be decrypted) is refused with a message to re-enter it in Settings, instead of starting SAP without a login.
- A data file found damaged while the app is running is now reported with the same
  "Saved data was recovered" dialog as at startup.
- A scheduled task added while a to-do save was in flight is no longer lost.
- Removing a credential unlinks its tiles first, so a failed removal cannot leave tiles pointing at it.
- Failures that are not shown on screen are written to `sap-launcher.log` in the data folder.
- Settings opens as a full page instead of a pop-up over the dashboard (content centred, up to 80rem wide).
- Tiles take **Application server** and **Instance** instead of a raw GUI parameter string; they are stored as `/H/<server>/S/32<instance>` (instance 01 = port 3201).
- **Save settings** keeps Settings open and confirms with "Settings saved" in its header, like a credential's own Save.

## Version 0.7.3
- Cloud sync: ticking a category again, changing the account and the first-sync choice now survive a
  restart before the next successful sync. Before, items could be deleted from the cloud or this PC.
- Cloud sync: a scheduled task that arrives from another PC while Settings is open is no longer deleted
  by the next Save settings.
- Cloud sync: turning sync off or changing the account stops a sync that is still running.
- A data file that another program has locked is retried briefly. If it stays locked, the backup is
  shown but nothing is saved or synced until the file can be read again.
- A to-do save that fails is reported, and the change is kept for the next save.
- Text being typed in a to-do edit is kept when the list is redrawn.
- Errors in a tile name the tile.
- `scripts\dist.ps1` builds only the installer, without your own servers; `-Personal` includes them.
  The portable 7z is gone, because the installer needs no admin rights.

## Version 0.7.2
- Credentials: the **Show** button next to Password is removed. A saved password is never loaded back,
  so there was nothing to show; while typing, the field's own eye icon reveals it.
- Cloud sync defaults for a new setup: **Tile order** unticked, **SAP shortcut path** ticked.
- New starter tiles for fresh installs: Production, Quality and Development (logon, client 500,
  current application servers), with automatic screen settings.
- RQ1 tiles default to the amber accent (was blue).
- The one-time import from the old Electron version is removed (the Electron app is retired).

## Version 0.7.1
- Cloud sync connects through WinHTTP, the Windows HTTP stack, so it reaches the internet the same
  way Edge does on a work PC: Windows proxy settings (including PAC scripts and auto-detect) are used,
  a proxy that asks for Windows sign-in gets the logged-in user's credentials, and certificates are
  checked against the Windows certificate store.
- When the cloud cannot be reached, the status line says why, e.g.
  "Offline (could not connect (firewall or proxy?)) · retrying in 5 min"; the same reason is written
  to `sap-launcher.log`.

## Version 0.7.0: cloud sync
Tiles, to-dos, scheduled tasks and (optionally) screen settings and the SAP path follow you across PCs
through one JSON document per Supabase user. The cloud copy doubles as the backup. **Credentials never
leave the PC** (DPAPI); a tile new to a PC links itself to a local credential with the same label, or
asks for one as before.

**One-time setup**
1. In the Supabase dashboard (Authentication › Users › Add user), create the sync account, e.g.
   `sync@example.com`, and tick *Auto Confirm User*.
2. In the SQL editor, run `supabase/sap_launcher.sql`. It adds the table `sap_launcher_sync` (one row
   per user, RLS: own row only) and the function `sap_launcher_push` (writes with a revision check).
   It changes nothing that exists.
3. In the app: Settings › Cloud sync › **Set up sync…**: project URL, publishable key, email and
   password. The password is stored DPAPI-encrypted in `cloud.local.json` in the data folder and is
   never shown again. If the cloud already has data, choose **Merge both**, **Use cloud copy** or
   **Replace cloud with this PC**.

**How it behaves**
- Local files stay the working copy: the app starts from them, offline included, and pulls in the
  background.
- Every save is pushed about 3 s later; other PCs' changes are pulled every 10 minutes, at start and on
  **Sync now**. Without a connection it retries silently every 5 minutes.
- Changes are merged per item: a change on one PC wins; if both PCs changed the same item, the cloud
  copy is kept (the status line says how many). Deleting on one PC deletes everywhere unless the other
  PC edited that item meanwhile.
- The cloud icon left of **Settings** shows the state: tick = synced, pulsing = syncing,
  struck through = offline, `!` = error (hover for details). It is hidden when sync is not set up.
- The checkboxes under Cloud sync choose what this PC syncs; unticked items stay on this PC only
  (by default tile order and screen settings stay local and the SAP path syncs; a synced SAP path is
  only applied on a PC where that file exists).
- `cloud-sync.json` in the data folder holds the last agreed copy used for merging. **Turn off sync**
  removes both files on this PC; the cloud copy stays.

## Version 0.2
Settings now manages the sapshcut path, launcher tiles, and separate Windows-DPAPI-encrypted credentials for each SAP system/client key. Credentials remain local and are never exported.


## Version 0.3
- Each tile shows its **Name** as the heading; beneath it the tile's credential label (or its system when no credential is linked) and the Transaction (or "Logon").
- Settings uses a labelled, responsive grid with wide inputs; rows wrap instead of compressing.
- **Stored credentials**: any number of records (Label, User ID, Password). Each tile picks one from a dropdown; tiles store the stable credential ID, not the label. Passwords are encrypted with Windows DPAPI (Electron safeStorage) and are never sent back to the UI. Leave Password empty when updating to keep the current one.
- **Resolution-aware layout**: Settings > General has Screen width, Screen height and optional UI scale (%). Everything is sized in rem; the root size = 16px x min(live window, configured screen / Windows display scale) / 1600x900 reference x UI scale. The home screen is fixed to the viewport (no page scrolling); only the tile area and task list scroll internally.
- To-do form uses a grid: task field on its own row; the date and Add button appear once the task field has text.
- Upgrading from 0.2: existing "SYSTEM-CLIENT" credentials are converted automatically (label = old key) and tiles are linked to them. Backups are kept as `*.v1.bak` in the app data folder.

## Version 0.4
- To-do: drag the ⋮⋮ grip to reorder; Edit (or double-click) to change text and due date; clear the date field to remove the due date.
- Due date field accepts `dd` (this month if today or later, otherwise next month), `dd-mm` (next year if already passed) or `dd-mm-yyyy`; the calendar button still opens a picker.
- Filters are Pending, Completed, All, starting on Pending.
- Window starts maximized; the first launcher tile is focused so Enter launches it.

## Version 0.5
- **Scheduled Tasks** live in Settings after Launcher Tiles: give a task a name, a start date, and a repeat interval of N days, weeks, months or years.
- When an occurrence is due, the scheduler inserts it at the top of the To-do list with a ↻ **Repeats** tag. Ticking completes only that occurrence; the schedule keeps running and the next instance appears when its date arrives.
- A fixed start date anchors the cadence, so completing a task late does not shift future occurrences. Month-end dates clamp safely (31 Jan → 28/29 Feb → 31 Mar).
- If the app was closed across several intervals, only the most recent missed occurrence is created, as one overdue task rather than a backlog.
- Removing a scheduled task deletes its pending instance and watermark; completed history remains until Clear completed and is never recreated.
- Byte-for-byte, a triggered task is a normal to-do instance: it can be edited, completed, or deleted without affecting its schedule.

## Data safety
- `launchers.json`, `credentials.enc.json`, `schedules.json` and `todos.json` keep a `.bak` copy of the last valid version.
- If a file is damaged, it is copied to `*.corrupt-<timestamp>` and the last good backup (or bundled defaults) is restored automatically. The app explains what happened at startup.
- A file that cannot be read (for example because it is locked) is left untouched rather than overwritten.
- A startup failure that cannot be recovered now shows an error dialog instead of failing silently.

## UI updates
- Launcher tiles show a **Launching…** state and ignore repeat clicks/Enter until the launch resolves.
- To-do rows update in place after a toggle or edit, so keyboard focus and list scroll stay put.
- Overdue tasks are highlighted with a red marker and an **Overdue · date** label.
- The to-do panel has an optional **Sort: due date** toggle. Manual order remains the default so drag reordering still works; drag handles are hidden while due-date sorting is active.
- Launch results are colour-coded (green success, red failure) and transient messages clear automatically.
- Tiles have a bottom accent bar; RP1 defaults to red, RQ1 to amber and RD1 to green. The accent can be changed per tile in Settings, with a live accent line at the top of each tile's settings box.
- The launcher search also matches client and system group; press Esc to clear it.
- The Settings tile editor supports drag or ↑/↓ reordering, Duplicate, and Remove with an inline confirmation and Undo prompt.
- Credential rows flag unsaved changes and list the tiles that use a credential before it is removed.
- Destructive actions (remove tile, remove credential, clear completed, discard settings) use inline confirmation instead of blocking dialogs.
- To-do grips are keyboard-focusable; press ↑/↓ on a grip to reorder that task. The date-picker button is also in the tab order.
- **Clear completed** appears at the bottom of the To-do panel on the All and Completed filters whenever completed tasks exist; it stays hidden on Pending.
- Settings has no bottom action bar: **Save settings** appears in the header to the left of Close only while there are unsaved changes.
- Closing Settings with unsaved changes asks whether to keep editing or discard, in the header. A second Close or Esc keeps editing; discarding requires the explicit **Discard changes** button.
- The SAP path has a **Browse…** picker and an inline check that the chosen file is `sapshcut.exe`.
