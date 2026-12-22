# SAP Launcher Dashboard
A Windows 11 dashboard for SAP GUI 8.00. One click on a tile starts SAP GUI and signs you in, next to a
to-do list with repeating tasks. Everything can optionally sync between PCs, except credentials.
It is a small native app built with Rust and Tauri 2; the installer is under 2 MB and needs no admin rights.

- [Features](#features)
- [Cloud sync](#cloud-sync)
- [Data and safety](#data-and-safety)
- [Build](#build)
- [Layout](#layout)
- [Version history](#version-history)

## Features

### Launching
- Each tile shows its name, then its credential label (or the system when no credential is linked) and
  its transaction (or "Logon").
- A tile shows **Launching…** and ignores further clicks until about 3 seconds after SAP GUI is started,
  so a double-click does not open two sessions. The result is shown in green or red below the tiles.
- The filter field matches the name, system, client, group, transaction and credential label. Esc clears it.
- The window starts maximized with the first tile focused, so Enter launches it.
- Only one copy of the app runs; starting it again brings the open window to the front.

### To-do list
- The due date accepts `dd` (this month, or the next one if that day has passed), `dd-mm` (next year if
  it has passed) or `dd-mm-yyyy`. The calendar button opens a picker.
- **Edit** or a double-click changes the text and due date. An empty date field removes the due date.
- Drag the ⋮⋮ grip to reorder, or focus it and press ↑/↓. **Sort: due date** turns manual order off.
- The filters are Pending (the default), Completed and All. **Clear completed** appears on the last two.
- Overdue tasks have a red marker and an **Overdue · date** label.

### Scheduled tasks
- Set these up in Settings: a task name, a start date and an interval of N days, weeks, months or years.
- When one is due, it appears at the top of the to-do list with a **↻ Repeats** tag. It can be edited,
  completed or deleted like any other task, without affecting the schedule.
- Dates are counted from the start date, so finishing late does not shift the next one. Month ends are
  respected (31 Jan → 28/29 Feb → 31 Mar).
- If the app was closed for a while, only the latest missed occurrence is added. No new one is added
  while an earlier one is still pending.
- Removing a scheduled task also removes its pending to-do. Completed ones stay until **Clear completed**.

### Settings
- **Tiles:** add, duplicate, remove (with Undo) and reorder them by dragging or with ↑/↓. Each has a name,
  system, client, accent colour, credential, optional transaction, and optional application server and
  instance (stored as `/H/<server>/S/32<instance>`, so instance 01 is port 3201). RP1 is red by default,
  RQ1 amber and RD1 green.
- **Credentials:** any number of label, user ID and password records, which tiles pick from a list.
  A saved password is never shown again; leave the field empty to keep it. Before you remove a credential,
  the app lists the tiles that use it.
- **SAP shortcut path:** has a **Browse…** button and checks that the file is `sapshcut.exe`.
- **Screen:** everything scales with the window, and with the screen width and height if you enter them.
  **UI scale** is an extra adjustment (100 = automatic).
- **Save settings** appears only while there are unsaved changes, and keeps Settings open. Closing with
  unsaved changes asks first.

## Cloud sync
Tiles, to-dos, scheduled tasks and (optionally) screen settings and the SAP path follow you across PCs
through one JSON document per Supabase user. The cloud copy is also your backup. **Credentials never
leave the PC**: a tile that is new to a PC links itself to a local credential with the same label, or
you pick one in Settings.

### One-time setup
1. In the Supabase dashboard (Authentication › Users › Add user), create the sync account, e.g.
   `sync@example.com`, and tick *Auto Confirm User*.
2. In the SQL editor, run `supabase/sap_launcher.sql`. It adds the table `sap_launcher_sync` (one row
   per user, who can read only that row) and the function `sap_launcher_push` (writes with a revision
   check). It changes nothing that exists.
3. In the app, open Settings › Cloud sync › **Set up sync…** and enter the project URL, publishable key,
   email and password. If the cloud already has data, choose **Merge both**, **Use cloud copy** or
   **Replace cloud with this PC**.

### How it behaves
- The app always starts from its local files, also offline, and syncs in the background: about 3 s after
  a save, every 10 minutes, at start and on **Sync now**. Without a connection it retries every 5 minutes.
- Changes are merged per item. If both PCs changed the same item, the cloud copy is kept and the status
  line says how many. Deleting on one PC deletes everywhere, unless the other PC changed that item meanwhile.
- The checkboxes choose what this PC syncs; unticked items stay on this PC only. By default tile order and
  screen settings are off. A synced SAP path is applied only where that file exists.
- Ticking a checkbox again combines both sides once and deletes nothing.
- The cloud icon next to **Settings** shows the state: tick = synced, pulsing = syncing, struck through =
  offline, `!` = error. Hover for details. It is hidden when sync is not set up.
- Connections use the Windows network settings: proxies (PAC and auto-detect included), proxy sign-in with
  the Windows account, and the Windows certificate store.
- **Turn off sync** removes the account and sync state from this PC. The cloud copy stays.

## Data and safety
Data is in `%APPDATA%\SAP-Launcher`:

| File | Contents |
|---|---|
| `launchers.json` | Tiles, SAP path and screen settings |
| `todos.json`, `schedules.json` | To-dos and scheduled tasks |
| `credentials.enc.json` | Credentials; user IDs and passwords are encrypted with Windows DPAPI |
| `cloud.local.json`, `cloud-sync.json` | Sync account (password encrypted with DPAPI) and the last agreed copy; only with sync |
| `sap-launcher.log` | Failures that are not shown on screen |

- On first start, `launchers.json` is created with the path
  `C:\Program Files\SAP\FrontEnd\SAPgui\sapshcut.exe` and a logon tile each for Production (RP1),
  Quality (RQ1) and Development (RD1), client 500.
- The first four files keep a `.bak` copy of the last valid version. A damaged file is copied to
  `*.corrupt-<timestamp>`, then restored from the backup (tiles fall back to the defaults, other lists
  start empty), and the app tells you.
- If another program has locked a file, the app retries briefly, then shows the backup. It saves and syncs
  nothing over that file until it can be read again.
- `sapshcut.exe` only accepts credentials as arguments, so tools that inspect processes on the PC can
  briefly see them. Prefer SAP Secure Login/SNC or SAP GUI SSO where available.

## Build

### Requirements
- Rust stable, MSVC toolchain (tested with 1.88).
- Tauri CLI 2: `cargo install tauri-cli --version "~2.11" --locked`
  (2.12+ needs rustc 1.92; on a newer toolchain plain `cargo install tauri-cli --locked` works).
- WebView2 runtime, which is built into Windows 11.

### Run and test
```
cargo tauri dev
cargo test
```
The date rules exist twice, in `ui/schedule-date.js` and in Rust, and must agree. The tests compare them
using 600 cases in `src-tauri/tests/schedule-fixture.json`. If the JS changes, regenerate the cases with
`node src-tauri/tests/gen-schedule-fixture.js`, the only step that needs Node.js.

### Package
```
powershell -ExecutionPolicy Bypass -File scripts\dist.ps1
```
This produces `dist\SAP-Launcher-Setup-<ver>.exe`, a per-user installer with Start menu and desktop
shortcuts. It embeds the example servers, so it can be shared; the build stops if one of your own
servers is found in the exe. Updating an existing installation keeps its tiles and servers.

### Personal builds
The repository ships `config/launchers.example.json`: the default SAP path and three starter tiles with
placeholder servers (192.0.2.x). To build with your own servers:
1. Copy it to `config/launchers.json` (ignored by git) and enter your application servers, instances and
   clients.
2. Run `cargo tauri dev`, or `scripts\dist.ps1 -Personal` for an installer. That installer is named
   `...-personal`; do not publish it.

Builds other than a plain `scripts\dist.ps1` use `config/launchers.json` when it exists.
`SAP_LAUNCHER_PUBLIC=1` forces the example.

Optionally, type your name into the empty `<p></p>` under "Dashboard" in `ui/index.html` before
building; don't commit that edit.

## Layout
| Path | Purpose |
|---|---|
| `ui/` | The interface: plain HTML, CSS and JS. `bridge.js` connects it to the backend |
| `src-tauri/src/commands.rs`, `state.rs` | Commands the UI calls, and the shared state behind them |
| `src-tauri/src/config.rs` | Tiles and settings: validation, migration, recovery |
| `src-tauri/src/credentials.rs`, `dpapi.rs` | Encrypted credentials |
| `src-tauri/src/todos.rs` | To-do storage |
| `src-tauri/src/schedules.rs`, `scheduler.rs`, `schedule_date.rs` | Scheduled tasks |
| `src-tauri/src/launch.rs` | SAP path check and launch |
| `src-tauri/src/cloud.rs`, `sync.rs`, `http.rs` | Cloud sync: Supabase client, merge and background worker, WinHTTP transport |
| `src-tauri/src/storage/safe_fs.rs` | Atomic writes, backups, damaged files |
| `src-tauri/src/applog.rs` | Log file |
| `supabase/sap_launcher.sql` | One-time Supabase setup for cloud sync |
| `src-tauri/icons/app-icon.svg` | App icon source. Render it to `app-icon.png` (1024 px), then `cargo tauri icon` makes the other sizes; keep only the files listed in `tauri.conf.json` |

## Version history

### 0.7.3
- Cloud sync no longer deletes items after a category is ticked again or the account is changed and the app
  restarts, or when a scheduled task arrives while Settings is open.
- Locked data files are never overwritten. Failed to-do saves are reported, and typed edits survive a redraw.
- Packaging makes only the installer, without your own servers. The portable archive is gone.

### 0.7.2
- New defaults: three starter tiles, RQ1 in amber, tile order not synced, SAP path synced.
- The Show button next to a credential's password is removed.

### 0.7.1
- Cloud sync works behind corporate proxies, and the status line says why the cloud cannot be reached.

### 0.7.0
- Cloud sync.

### 0.6.1 and earlier
- Tiles, credentials, to-do list, scheduled tasks and full-page Settings.
