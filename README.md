# SAP Launcher Dashboard
Windows 11 Electron dashboard for SAP GUI 8.00.

## Run
1. Install Node.js LTS.
2. Open PowerShell in this folder.
3. Run `npm install`.
4. Run `npm start`.

## Package
Run `npm run dist`. The NSIS installer is created in `dist`.

## Current launchers
- Production: RP1, client 500, direct application-server route, logon only.
- Dev: RD1, client 500, transaction ZPRA.
- Monthly Lock: RP1, client 500, direct application-server route, transaction ZPRAMPMAPPROVEMAINT.

Credentials are entered in Settings and are not written to the launcher JSON file. Note: sapshcut requires credentials as arguments, so they can be transiently visible to local process-inspection tools. Prefer SAP Secure Login/SNC or SAP GUI SSO when available.


## Version 0.2
Settings now manages the sapshcut path, launcher tiles, and separate Windows-DPAPI-encrypted credentials for each SAP system/client key. Credentials remain local under Electron userData and are never exported.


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
- Tiles have a bottom accent bar; RP1 defaults to red, RQ1 to blue and RD1 to green. The accent can be changed per tile in Settings, with a live accent line at the top of each tile's settings box.
- The launcher search also matches client and system group; press Esc to clear it.
- The Settings tile editor supports drag or ↑/↓ reordering, Duplicate, and Remove with an inline confirmation and Undo prompt.
- Credential rows can show/hide the password, flag unsaved changes, and list the tiles that use a credential before it is removed.
- Destructive actions (remove tile, remove credential, clear completed, discard settings) use inline confirmation instead of blocking dialogs.
- To-do grips are keyboard-focusable; press ↑/↓ on a grip to reorder that task. The date-picker button is also in the tab order.
- **Clear completed** appears at the bottom of the To-do panel on the All and Completed filters whenever completed tasks exist; it stays hidden on Pending.
- Settings has no bottom action bar: **Save settings** appears in the header to the left of Close only while there are unsaved changes.
- Closing Settings with unsaved changes asks whether to keep editing or discard, in the header. A second Close or Esc keeps editing; discarding requires the explicit **Discard changes** button.
- The SAP path has a **Browse…** picker and an inline check that the chosen file is `sapshcut.exe`.
