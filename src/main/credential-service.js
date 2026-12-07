const { app, safeStorage } = require('electron');
const fs = require('fs');
const path = require('path');
const { preserveCorrupt, writeJsonAtomic, backupIfValid } = require('./storage/safe-fs');

// Passwords and user IDs are encrypted with Electron safeStorage (Windows DPAPI).
// Only the label is stored in clear so it can be shown in dropdowns.
// Passwords are never returned to the renderer.
const ID_RE = /^[a-z0-9-]{3,40}$/;
const filePath = () => path.join(app.getPath('userData'), 'credentials.enc.json');

let warning = null;
let corruptKept = null;
let corruptHandled = false;
let recoveryReported = false;

function normalize(d) {
  if (!d || typeof d !== 'object' || !d.items || typeof d.items !== 'object' || Array.isArray(d.items)) {
    throw new Error('unexpected format');
  }
  if (d.schemaVersion === 2) return d;
  // v1 stored one credential per "SYSTEM-CLIENT" key. Keep them: id = lowercased key, label = original key.
  const items = {};
  for (const [k, v] of Object.entries(d.items)) {
    const id = k.toLowerCase();
    if (ID_RE.test(id)) items[id] = { label: k, user: v.user, password: v.password, updatedAt: v.updatedAt };
  }
  return { schemaVersion: 2, items, migrated: true };
}

function recoverDb(f, what, err, heal) {
  if (heal && !corruptHandled) {
    corruptHandled = true;
    corruptKept = preserveCorrupt(f);
  }
  const kept = corruptKept ? ` A copy was kept at "${corruptKept}".` : '';
  let restored = null;
  try {
    restored = normalize(JSON.parse(fs.readFileSync(f + '.bak', 'utf8')));
  } catch { /* no usable backup */ }
  const clean = { schemaVersion: 2, items: restored ? restored.items : {} };
  if (!recoveryReported) {
    recoveryReported = true;
    warning = `The stored credentials ${what} (${err.message}).${kept} ` +
      (restored ? 'The last good backup was restored.' : 'No usable backup was found, so the credential list starts empty.') +
      (heal ? '' : ' The original file was left untouched.');
  }
  // Only write over a genuinely damaged file; a locked/unreadable one is left alone.
  // Once the primary is healed it is safe to back it up again.
  if (heal) { try { writeJsonAtomic(f, clean); corruptHandled = false; } catch { /* keep using the in-memory copy */ } }
  return clean;
}

function readDb() {
  const f = filePath();
  let text;
  try {
    text = fs.readFileSync(f, 'utf8');
  } catch (e) {
    if (e.code === 'ENOENT') return { schemaVersion: 2, items: {} };
    return recoverDb(f, 'could not be read', e, false);
  }
  try {
    return normalize(JSON.parse(text));
  } catch (e) {
    return recoverDb(f, 'file is damaged', e, true);
  }
}

function atomicWrite(d) {
  const f = filePath();
  // If we recovered from damage, the current file is still the damaged one;
  // do not let backupIfValid replace the good .bak with it.
  if (!corruptHandled) backupIfValid(f);
  writeJsonAtomic(f, d);
}

function migrate() {
  const d = readDb();
  if (!d.migrated) return;
  // Only keep the original v1 file if it is still readable; otherwise the
  // damaged copy has already been preserved by recoverDb().
  if (!corruptHandled) {
    try { fs.copyFileSync(filePath(), filePath() + '.v1.bak'); } catch { /* best effort */ }
  }
  delete d.migrated;
  try { atomicWrite(d); } catch { /* keep the migrated data in memory */ }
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

// Returns the recovery warning once, so the UI can tell the user what happened.
function takeWarning() { const w = warning; warning = null; return w; }

module.exports = { list, save, load, remove, migrate, takeWarning };
