const { app, safeStorage } = require('electron');
const fs = require('fs');
const path = require('path');

// Passwords and user IDs are encrypted with Electron safeStorage (Windows DPAPI).
// Only the label is stored in clear so it can be shown in dropdowns.
// Passwords are never returned to the renderer.
const ID_RE = /^[a-z0-9-]{3,40}$/;
const filePath = () => path.join(app.getPath('userData'), 'credentials.enc.json');

function readDb() {
  let d;
  try { d = JSON.parse(fs.readFileSync(filePath(), 'utf8')); } catch { return { schemaVersion: 2, items: {} }; }
  if (d.schemaVersion === 2 && d.items) return d;
  // v1 stored one credential per "SYSTEM-CLIENT" key. Keep them: id = lowercased key, label = original key.
  const items = {};
  for (const [k, v] of Object.entries(d.items || {})) {
    const id = k.toLowerCase();
    if (ID_RE.test(id)) items[id] = { label: k, user: v.user, password: v.password, updatedAt: v.updatedAt };
  }
  return { schemaVersion: 2, items, migrated: true };
}

function atomicWrite(d) {
  const f = filePath(), t = f + '.tmp';
  fs.mkdirSync(path.dirname(f), { recursive: true });
  fs.writeFileSync(t, JSON.stringify(d, null, 2), 'utf8');
  fs.renameSync(t, f);
}

function migrate() {
  const d = readDb();
  if (!d.migrated) return;
  fs.copyFileSync(filePath(), filePath() + '.v1.bak');
  delete d.migrated;
  atomicWrite(d);
}

function requireEncryption() {
  if (!safeStorage.isEncryptionAvailable()) throw new Error('Windows secure storage is unavailable');
}

const enc = s => safeStorage.encryptString(s).toString('base64');
const dec = s => safeStorage.decryptString(Buffer.from(s, 'base64'));

// Safe for the renderer: id, label and user ID only. Never the password.
function list() {
  return Object.entries(readDb().items)
    .map(([id, x]) => {
      let userId = '';
      try { userId = dec(x.user); } catch { /* undecryptable under another Windows account */ }
      return { id, label: x.label, userId };
    })
    .sort((a, b) => a.label.localeCompare(b.label));
}

function save({ id, label, username, password }) {
  if (!ID_RE.test(String(id))) throw new Error('Invalid credential ID');
  label = String(label || '').trim();
  username = String(username || '').trim();
  password = String(password || '');
  if (!label || label.length > 40) throw new Error('Label is required (max 40 characters)');
  if (!username) throw new Error('User ID is required');
  requireEncryption();
  const d = readDb();
  delete d.migrated;
  const existing = d.items[id];
  if (!existing && !password) throw new Error('Password is required for a new credential');
  for (const [otherId, x] of Object.entries(d.items)) {
    if (otherId !== id && x.label.toLowerCase() === label.toLowerCase()) throw new Error(`Label "${label}" is already used`);
  }
  d.items[id] = {
    label,
    user: enc(username),
    password: password ? enc(password) : existing.password, // blank = keep current password
    updatedAt: new Date().toISOString()
  };
  atomicWrite(d);
  return true;
}

function load(id) {
  const x = readDb().items?.[id];
  if (!x) return null;
  requireEncryption();
  return { username: dec(x.user), password: dec(x.password) };
}

function remove(id) {
  const d = readDb();
  delete d.migrated;
  delete d.items[id];
  atomicWrite(d);
  return true;
}

module.exports = { list, save, load, remove, migrate };
