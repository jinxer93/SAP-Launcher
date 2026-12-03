const { app } = require('electron');
const fs = require('fs');
const path = require('path');

const SCHEMA = 2;
const CRED_ID = /^[a-z0-9-]{3,40}$/;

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
  const f = userFile(), t = f + '.tmp';
  fs.writeFileSync(t, JSON.stringify(d, null, 2), 'utf8');
  fs.renameSync(t, f);
}

function load(credentialIds = []) {
  const f = userFile();
  if (!fs.existsSync(f)) fs.copyFileSync(bundled(), f);
  const raw = JSON.parse(fs.readFileSync(f, 'utf8'));
  const migrated = raw.schemaVersion === 1;
  const clean = validate(migrate(raw, credentialIds));
  if (migrated) { fs.copyFileSync(f, f + '.v1.bak'); write(clean); }
  return clean;
}

function save(d) {
  const clean = validate(d);
  write(clean);
  return clean;
}

module.exports = { load, save };
