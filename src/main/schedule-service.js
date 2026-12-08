const { app } = require('electron');
const fs = require('fs');
const path = require('path');
const { preserveCorrupt, writeJsonAtomic, backupIfValid } = require('./storage/safe-fs');
const { UNITS, isIsoDate } = require('../shared/schedule-date');

// Scheduled-task definitions plus the per-schedule "last triggered" watermark.
// Definitions are edited in Settings; the watermark is owned by the scheduler.
const ID_RE = /^[a-z0-9-]{3,40}$/;

let doc = null;
let warning = null;
let corruptKept = null;
let warningReported = false;
let recovered = false;

const filePath = () => path.join(app.getPath('userData'), 'schedules.json');
const blank = () => ({ schemaVersion: 1, schedules: [], lastTriggered: {} });

function cleanSchedule(x, seen) {
  if (!x || typeof x !== 'object') throw new Error('Invalid scheduled task');
  const id = String(x.id || '');
  if (!ID_RE.test(id) || seen.has(id)) throw new Error('Invalid or duplicate scheduled-task ID');
  seen.add(id);
  const text = String(x.text || '').trim().slice(0, 300);
  if (!text) throw new Error('Scheduled tasks need a task name');
  const every = Number(x.every);
  if (!Number.isInteger(every) || every < 1 || every > 999) {
    throw new Error('Repeat interval must be a whole number between 1 and 999');
  }
  if (!UNITS.includes(x.unit)) throw new Error('Repeat unit must be days, weeks, months or years');
  const startDate = String(x.startDate || '');
  if (!isIsoDate(startDate)) throw new Error('Scheduled tasks need a valid start date');
  return { id, text, every, unit: x.unit, startDate, enabled: x.enabled !== false };
}

function cleanList(list) {
  if (!Array.isArray(list) || list.length > 200) throw new Error('Invalid scheduled-task data');
  const seen = new Set();
  return list.map(x => cleanSchedule(x, seen));
}

function normalize(raw) {
  if (!raw || raw.schemaVersion !== 1 || !Array.isArray(raw.schedules)) throw new Error('unexpected format');
  const schedules = cleanList(raw.schedules);
  const known = new Set(schedules.map(s => s.id));
  const lastTriggered = {};
  const state = raw.lastTriggered && typeof raw.lastTriggered === 'object' ? raw.lastTriggered : {};
  for (const [id, date] of Object.entries(state)) {
    if (known.has(id) && isIsoDate(String(date))) lastTriggered[id] = String(date);
  }
  return { schemaVersion: 1, schedules, lastTriggered };
}

function persist(d) {
  writeJsonAtomic(filePath(), d);
}

function recover(what, err, heal) {
  if (heal && !corruptKept) corruptKept = preserveCorrupt(filePath());
  let restored = null;
  try {
    restored = normalize(JSON.parse(fs.readFileSync(filePath() + '.bak', 'utf8')));
  } catch { /* no usable backup */ }
  if (!warningReported) {
    warningReported = true;
    warning = `The scheduled-task file ${what} (${err.message}).` +
      (corruptKept ? ` A copy was kept at "${corruptKept}".` : '') +
      (restored ? ' The last backup was restored.' : ' The list starts empty.') +
      (heal ? '' : ' The original file was left untouched.');
  }
  const result = restored || blank();
  // Only replace a genuinely damaged file; a locked one is left alone.
  if (heal) {
    try { persist(result); } catch { recovered = true; /* keep the in-memory copy */ }
  }
  return result;
}

function load() {
  const f = filePath();
  let text;
  try { text = fs.readFileSync(f, 'utf8'); }
  catch (e) {
    if (e.code === 'ENOENT') { doc = blank(); return doc; }
    doc = recover('could not be read', e, false);
    return doc;
  }
  try {
    doc = normalize(JSON.parse(text));
    return doc;
  } catch (e) {
    const transient = Boolean(e && e.code);
    doc = recover('is damaged', e, !transient);
    return doc;
  }
}

const takeWarning = () => { const w = warning; warning = null; return w; };
const list = () => (doc || blank()).schedules.map(s => ({ ...s }));
const state = () => ({ ...(doc || blank()).lastTriggered });
const cleanInput = list => cleanList(list);

function saveSchedules(input) {
  const schedules = cleanList(input);
  const known = new Set(schedules.map(s => s.id));
  const lastTriggered = {};
  for (const [id, date] of Object.entries(state())) {
    if (known.has(id)) lastTriggered[id] = date;
  }
  const next = { schemaVersion: 1, schedules, lastTriggered };
  // After a recovery the file on disk is the damaged one; keep the good .bak.
  if (!recovered) backupIfValid(filePath());
  persist(next);
  doc = next;
  return { schedules: list(), lastTriggered: state() };
}

// Persist only watermark changes made by the scheduler. Unknown ids are ignored.
function markTriggered(updates) {
  const d = doc || blank();
  const known = new Set(d.schedules.map(s => s.id));
  let changed = false;
  for (const [id, date] of Object.entries(updates || {})) {
    if (!known.has(id) || !isIsoDate(String(date))) continue;
    if (d.lastTriggered[id] !== date) { d.lastTriggered[id] = date; changed = true; }
  }
  if (changed) persist(d);
  return changed;
}

module.exports = { load, takeWarning, list, state, saveSchedules, cleanInput, markTriggered };
