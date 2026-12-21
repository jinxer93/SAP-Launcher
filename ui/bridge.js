// Recreates the Electron preload API (window.dashboard) on top of Tauri IPC,
// so app.js runs unchanged. Tauri rejects with plain strings; app.js reads
// e.message, so every rejection is wrapped in an Error.
//
// `rev` is the backend's to-do revision that app.js's list is based on. It is
// updated in the same tick as app.js adopts a list (load or todos:changed) and
// sent with every save, so the backend can put back scheduled instances the
// renderer had not seen yet instead of overwriting them.
(function () {
  let rev = 0;
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const call = (cmd, args) => invoke(cmd, args).catch(e => {
    throw e instanceof Error ? e : new Error(typeof e === 'string' ? e : (e && e.message) || String(e));
  });
  const subscribe = (event, cb) => {
    let unlisten = null, stopped = false;
    listen(event, e => cb(e.payload)).then(fn => { if (stopped) fn(); else unlisten = fn; });
    return () => { stopped = true; if (unlisten) unlisten(); };
  };
  window.dashboard = {
    listLaunchers: () => call('list_launchers'),
    launch: id => call('launch', { id }),
    listTodos: () => call('list_todos_rev').then(r => { rev = Math.max(rev, r.rev); return r.items; }),
    saveTodos: items => call('save_todos', { items, rev }),
    onTodosChanged: cb => {
      let unlisten = null, stopped = false;
      listen('todos:changed', e => {
        if (e.payload && typeof e.payload.rev === 'number') rev = Math.max(rev, e.payload.rev);
        cb(e.payload);
      }).then(fn => {
        if (stopped) fn(); else unlisten = fn;
      });
      return () => { stopped = true; if (unlisten) unlisten(); };
    },
    getDisplay: () => call('get_display'),
    getSettings: () => call('get_settings'),
    saveSettings: d => call('save_settings', { d }),
    checkSapPath: p => call('check_sap_path', { p }),
    pickSapPath: () => call('pick_sap_path'),
    listCredentials: () => call('list_credentials'),
    saveCredential: d => call('save_credential', { d }),   // { id, label, username, password }
    removeCredential: id => call('remove_credential', { id }),
    // Cloud sync (v0.7.0)
    getSyncStatus: () => call('get_sync_status'),
    syncNow: () => call('sync_now'),
    setupSync: d => call('setup_sync', { d }),   // { supabaseUrl, publishableKey, email, password, mode }
    disableSync: () => call('disable_sync'),
    onSyncStatus: cb => subscribe('sync:status', cb),
    onLaunchersChanged: cb => subscribe('launchers:changed', cb)
  };
})();
