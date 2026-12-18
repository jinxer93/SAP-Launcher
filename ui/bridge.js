// Recreates the Electron preload API (window.dashboard) on top of Tauri IPC,
// so app.js runs unchanged. Tauri rejects with plain strings; app.js reads
// e.message, so every rejection is wrapped in an Error.
(function () {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const call = (cmd, args) => invoke(cmd, args).catch(e => {
    throw e instanceof Error ? e : new Error(typeof e === 'string' ? e : (e && e.message) || String(e));
  });
  window.dashboard = {
    listLaunchers: () => call('list_launchers'),
    launch: id => call('launch', { id }),
    listTodos: () => call('list_todos'),
    saveTodos: items => call('save_todos', { items }),
    onTodosChanged: cb => {
      let unlisten = null, stopped = false;
      listen('todos:changed', e => cb(e.payload)).then(fn => {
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
    removeCredential: id => call('remove_credential', { id })
  };
})();
