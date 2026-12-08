const { app, BrowserWindow, ipcMain, dialog } = require('electron');
const path = require('path'), fs = require('fs');
const { spawn } = require('child_process');
const { LocalJsonStorage } = require('./storage/local-json-adapter');
const configs = require('./config-service');
const credentials = require('./credential-service');
const scheduleStore = require('./schedule-service');
const { sweep } = require('./scheduler');
const { isoOf } = require('../shared/schedule-date');
let win, config, store;

function createWindow() {
  win = new BrowserWindow({ show: false, width: 1280, height: 780, minWidth: 820, minHeight: 560, webPreferences: { preload: path.join(__dirname, '../preload/preload.js'), contextIsolation: true, nodeIntegration: false, sandbox: true } });
  win.removeMenu();
  win.once('ready-to-show', () => { win.maximize(); win.show(); win.webContents.focus(); });
  win.loadFile(path.join(__dirname, '../renderer/index.html'));
}
app.whenReady().then(() => {
  const warnings = [];
  try {
    credentials.migrate();
    const credentialWarning = credentials.takeWarning();
    if (credentialWarning) warnings.push(credentialWarning);

    const loaded = configs.load(credentials.list().map(c => c.id));
    config = loaded.config;
    if (loaded.warning) warnings.push(loaded.warning);

    store = new LocalJsonStorage(path.join(app.getPath('userData'), 'todos.json'));
    store.read();
    const todoWarning = store.takeWarning();
    if (todoWarning) warnings.push(todoWarning);

    scheduleStore.load();
    const scheduleWarning = scheduleStore.takeWarning();
    if (scheduleWarning) warnings.push(scheduleWarning);

    runSweep();
    createWindow();
    setInterval(runSweep, 10 * 60 * 1000);
  } catch (err) {
    dialog.showErrorBox('SAP Launcher could not start', String(err && err.message ? err.message : err));
    app.quit();
    return;
  }

  // A damaged file is recovered automatically; tell the user where the copy went.
  if (warnings.length) {
    win.once('ready-to-show', () => {
      dialog.showMessageBox(win, {
        type: 'warning',
        title: 'Saved data was recovered',
        message: 'SAP Launcher found a problem with its saved data.',
        detail: warnings.join('\n\n'),
        buttons: ['OK']
      });
    });
  }
});
app.on('window-all-closed', () => { if (process.platform !== 'darwin') app.quit(); });

// Recurring tasks -----------------------------------------------------------------
// The scheduler adds one instance for the latest due occurrence of each enabled
// schedule. The renderer is told immediately so its in-memory to-do array stays
// in step with the main process.
function notifyTodos(added = []) {
  if (!win || win.isDestroyed()) return;
  win.webContents.send('todos:changed', { items: store.read().items, added: added.map(x => x.text) });
}

function runSweep() {
  if (!store) return;
  let result;
  try {
    result = sweep({
      schedules: scheduleStore.list(),
      items: store.read().items,
      lastTriggered: scheduleStore.state(),
      today: isoOf(new Date())
    });
  } catch (e) {
    console.error('Scheduled-task check failed:', e);
    return;
  }
  if (result.added.length) {
    try {
      store.save(result.items);
      scheduleStore.markTriggered(result.lastTriggered);
    } catch (e) {
      console.error('Could not save a scheduled task:', e);
      return;
    }
    notifyTodos(result.added);
  } else if (result.advanced) {
    try { scheduleStore.markTriggered(result.lastTriggered); }
    catch (e) { console.error('Could not save scheduled-task state:', e); }
  }
}

// Tiles sent to the renderer never include GUI parameters or credential references.
// The credential label is public, so include it for the tile subtitle.
const publicTiles = () => {
  const labels = new Map(credentials.list().map(c => [c.id, c.label]));
  return config.launchers
    .filter(x => x.enabled)
    .sort((a, b) => a.order - b.order)
    .map(({ guiParm, credentialId, ...x }) => ({ ...x, credentialLabel: credentialId ? labels.get(credentialId) || null : null }));
};

// Validate the configured executable up front so Settings can report a bad path
// instead of the first launch failing.
function checkSapPath(p) {
  const value = String(p || '').trim();
  if (!value) return { ok: false, message: 'Choose the SAP shortcut program (sapshcut.exe).' };
  let st;
  try { st = fs.statSync(value); }
  catch { return { ok: false, message: 'File not found at that path.' }; }
  if (!st.isFile()) return { ok: false, message: 'That path is a folder, not sapshcut.exe.' };
  if (path.basename(value).toLowerCase() !== 'sapshcut.exe') return { ok: false, message: 'That file is not sapshcut.exe.' };
  return { ok: true, message: 'sapshcut.exe found.' };
}
ipcMain.handle('sap:checkPath', (_e, p) => checkSapPath(p));
ipcMain.handle('sap:pickPath', async () => {
  const r = await dialog.showOpenDialog(win, {
    title: 'Select sapshcut.exe',
    properties: ['openFile'],
    filters: [{ name: 'SAP shortcut', extensions: ['exe'] }]
  });
  return r.canceled ? null : r.filePaths[0];
});

ipcMain.handle('launchers:list', () => publicTiles());
ipcMain.handle('display:get', () => config.display);
ipcMain.handle('settings:get', () => ({ sapshcutPath: config.sapshcutPath, display: config.display, launchers: config.launchers, credentials: credentials.list(), schedules: scheduleStore.list() }));
ipcMain.handle('settings:save', (_e, d) => {
  const known = new Set(credentials.list().map(c => c.id));
  for (const x of d.launchers || []) {
    if (x.credentialId && !known.has(x.credentialId)) throw new Error(`Tile "${x.label}" uses a stored credential that no longer exists`);
  }
  const pathCheck = checkSapPath(d.sapshcutPath);
  if (!pathCheck.ok) throw new Error(`SAP shortcut path: ${pathCheck.message}`);
  // Validate schedules before writing anything so a bad row cannot leave a
  // half-saved Settings dialog.
  const scheduleInput = Array.isArray(d.schedules) ? scheduleStore.cleanInput(d.schedules) : null;
  config = configs.save({ schemaVersion: 2, sapshcutPath: String(d.sapshcutPath || '').trim(), display: d.display, launchers: d.launchers });
  let todosChanged = false;
  if (scheduleInput) {
    const saved = scheduleStore.saveSchedules(scheduleInput);
    const byId = new Map(saved.schedules.map(s => [s.id, s]));
    const next = [];
    for (const item of store.read().items) {
      if (item.scheduleId && !item.completed) {
        // Removing a schedule drops its pending instance; completed history stays.
        if (!byId.has(item.scheduleId)) { todosChanged = true; continue; }
        const s = byId.get(item.scheduleId);
        // Keep the visible pending task in step with a renamed schedule.
        if (item.text !== s.text) { todosChanged = true; next.push({ ...item, text: s.text }); continue; }
      }
      next.push(item);
    }
    if (todosChanged) store.save(next);
  }
  runSweep();
  if (todosChanged) notifyTodos();
  return { display: config.display, todos: store.read().items };
});
ipcMain.handle('credentials:list', () => credentials.list());
ipcMain.handle('credentials:save', (_e, d) => { credentials.save(d); return credentials.list(); });
ipcMain.handle('credentials:remove', (_e, id) => {
  credentials.remove(id);
  config.launchers.forEach(x => { if (x.credentialId === id) x.credentialId = null; });
  config = configs.save(config);
  return credentials.list();
});

ipcMain.handle('sap:launch', async (_e, req) => {
  const item = config.launchers.find(x => x.id === req.id && x.enabled);
  if (!item) throw new Error('Unknown launcher');
  if (!fs.existsSync(config.sapshcutPath)) throw new Error('sapshcut.exe was not found at the configured path. Check Settings.');
  if (!item.credentialId) throw new Error(`Select a stored credential for "${item.label}" in Settings`);
  const c = credentials.load(item.credentialId);
  if (!c) throw new Error(`The stored credential for "${item.label}" no longer exists`);
  const args = ['-maxgui', `-client=${item.client}`, `-system=${item.system}`];
  if (item.guiParm) args.push(`-guiparm=${item.guiParm}`);
  if (item.transaction) args.push(`-command=${item.transaction}`);
  args.push(`-user=${c.username}`, `-pw=${c.password}`);
  try {
    return await new Promise((resolve, reject) => {
      const child = spawn(config.sapshcutPath, args, { windowsHide: true, detached: true, stdio: 'ignore', shell: false });
      child.once('error', e => reject(new Error(`SAP launch failed: ${e.message}`)));
      child.once('spawn', () => { child.unref(); resolve({ ok: true, label: item.label }); });
    });
  } finally { c.username = ''; c.password = ''; args.fill(''); }
});
ipcMain.handle('todos:list', () => { runSweep(); return store.read().items; });
ipcMain.handle('todos:save', (_e, items) => store.save(items));
