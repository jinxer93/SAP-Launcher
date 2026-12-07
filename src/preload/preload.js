const { contextBridge, ipcRenderer } = require('electron');
const call = (ch, ...a) => ipcRenderer.invoke(ch, ...a);
contextBridge.exposeInMainWorld('dashboard', {
  listLaunchers: () => call('launchers:list'),
  launch: id => call('sap:launch', { id }),
  listTodos: () => call('todos:list'),
  saveTodos: items => call('todos:save', items),
  getDisplay: () => call('display:get'),
  getSettings: () => call('settings:get'),
  saveSettings: d => call('settings:save', d),
  checkSapPath: p => call('sap:checkPath', p),
  pickSapPath: () => call('sap:pickPath'),
  listCredentials: () => call('credentials:list'),
  saveCredential: d => call('credentials:save', d),   // { id, label, username, password }
  removeCredential: id => call('credentials:remove', id)
});
