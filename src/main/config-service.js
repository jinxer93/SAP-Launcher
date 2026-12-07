const { app } = require('electron');
const fs = require('fs');
const path = require('path');
const { preserveCorrupt, readJson, writeJsonAtomic, backupIfValid } = require('./storage/safe-fs');

const SCHEMA = 2;
const CRED_ID = /^[a-z0-9-]{3,40}$/;
const ACCENTS = ['red', 'amber', 'green', 'blue', 'purple', 'slate'];
const DEFAULT_ACCENT = { RP1: 'red', RQ1: 'blue', RD1: 'green' };

const userFile = () => path.join(app.getPath('userData'), 'launchers.json');
const bundled = () => path.join(app.getAppPath(), 'config', 'launchers.json');

function intOrNull(v, min, max, name) {
  if (v === null || v === undefined || v === '') return null;
  const n = Number(v);
  if (!Number.isInteger(n) || n < min || n > max) throw new Error(`${name} must be a whole number between ${min} and ${max}`);
  return n;
}

function cleanDisplay(d = {}) {
  const w = intOrNull(d.screenWidth, 640, 16384, 'Screen width');
  const h = intOrNull(d.screenHeight, 360, 16384, 'Screen height');
  if ((w === null) !== (h === null)) throw new Error('Enter both screen width and height, or leave both empty');
  const u = intOrNull(d.uiScale, 50, 200, 'UI scale') ?? 100;
  return { screenWidth: w, screenHeight: h, uiScale: u };
}

function cleanLauncher(x, seen) {
  if (!/^[a-z0-9-]+$/.test(x.id) || seen.has(x.id)) throw new Error('Invalid or duplicate tile ID');
  seen.add(x.id);
  const label = String(x.label || '').trim().slice(0, 40);
  if (!label || !/^[A-Z0-9]{2,10}$/.test(x.system) || !/^[0-9]{3}$/.test(x.client)) throw new Error('Invalid tile name, system or client');
  if (x.transaction && !/^[A-Z0-9_\/]{1,30}$/.test(x.transaction)) throw new Error('Invalid transaction');
  if (x.guiParm && !/^\/H\/[A-Za-z0-9.-]+\/S\/[0-9]+$/.test(x.guiParm)) throw new Error('Invalid GUI parameter');
  return {
    id: x.id,
    label,
    group: x.group || (x.transaction ? 'SAP Transactions' : 'SAP Clients'),
    system: x.system,
    client: x.client,
    guiParm: x.guiParm || null,
    transaction: x.transaction || null,
    credentialId: x.credentialId && CRED_ID.test(x.credentialId) ? x.credentialId : null,
    accent: ACCENTS.includes(x.accent) ? x.accent : (DEFAULT_ACCENT[x.system] || 'slate'),
    order: Number.isFinite(x.order) ? x.order : 0,
    enabled: Boolean(x.enabled)
  };
}

function validate(d) {
  if (d.schemaVersion !== SCHEMA || !Array.isArray(d.launchers) || !d.sapshcutPath) throw new Error('Invalid configuration');
  const seen = new Set();
  return {
    schemaVersion: SCHEMA,
    sapshcutPath: String(d.sapshcutPath),
    display: cleanDisplay(d.display),
    launchers: d.launchers.map(x => cleanLauncher(x, seen))
  };
}

// v1 -> v2: add display settings; point each tile at the migrated credential "<system>-<client>" if one exists.
function migrate(d, credentialIds) {
  if (d.schemaVersion !== 1) return d;
  return {
    ...d,
    schemaVersion: SCHEMA,
    display: { screenWidth: null, screenHeight: null, uiScale: 100 },
    launchers: d.launchers.map(x => {
      const key = `${x.system}-${x.client}`.toLowerCase();
      const { credentialKey, ...rest } = x;
      return { ...rest, credentialId: credentialIds.includes(key) ? key : null };
    })
  };
}

function write(d) {
  const f = userFile();
  backupIfValid(f);
  writeJsonAtomic(f, d);
}

function tryLoad(file, credentialIds) {
  const raw = readJson(file);
  const migrated = Boolean(raw) && raw.schemaVersion === 1;
  const clean = validate(migrate(raw, credentialIds));
  return { clean, migrated };
}

function recoverFrom(f, credentialIds, heal, reason) {
  const kept = heal ? preserveCorrupt(f) : null;
  const sources = [
    [f + '.bak', 'the last good backup'],
    [bundled(), 'the bundled defaults']
  ];
  for (const [source, name] of sources) {
    if (!fs.existsSync(source)) continue;
    try {
      const { clean } = tryLoad(source, credentialIds);
      // Do not call write() here: it could replace the good backup with the damaged file.
      if (heal) writeJsonAtomic(f, clean);
      return {
        config: clean,
        warning: reason + ' ' +
          (kept ? `A copy of the damaged file was kept at "${kept}". ` : '') +
          `Restored ${name}.` +
          (heal ? '' : ' The original file was left untouched.')
      };
    } catch { /* try the next source */ }
  }
  throw new Error(
    reason + ' No usable backup was found.' +
    (kept ? ` A copy of the damaged file was kept at "${kept}".` : '')
  );
}

// Returns { config, warning }. A damaged or structurally invalid user file is
// copied aside, then the last good backup (or the bundled defaults) is restored.
function load(credentialIds = []) {
  const f = userFile();
  if (!fs.existsSync(f)) fs.copyFileSync(bundled(), f);

  let raw;
  try {
    raw = readJson(f);
  } catch (err) {
    // An fs error (for example a locked file) is likely temporary: do not overwrite it.
    const transient = Boolean(err && err.code);
    return recoverFrom(f, credentialIds, !transient,
      `The saved launcher configuration could not be read (${err.message}).`);
  }

  try {
    const migrated = Boolean(raw) && raw.schemaVersion === 1;
    const clean = validate(migrate(raw, credentialIds));
    if (migrated) {
      try { fs.copyFileSync(f, f + '.v1.bak'); } catch { /* best effort */ }
      write(clean);
    }
    return { config: clean, warning: null };
  } catch (err) {
    // Valid JSON but an invalid structure is still corruption.
    return recoverFrom(f, credentialIds, true,
      `The saved launcher configuration is invalid (${err.message}).`);
  }
}

function save(d) {
  const clean = validate(d);
  write(clean);
  return clean;
}

module.exports = { load, save };
