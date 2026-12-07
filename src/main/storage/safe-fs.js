const fs = require('fs');
const path = require('path');

// Timestamp safe for use in Windows file names.
function timestamp() {
  return new Date().toISOString().replace(/[:.]/g, '-');
}

// Copy a damaged file aside so a later write cannot destroy the only copy.
function preserveCorrupt(file) {
  const dest = `${file}.corrupt-${timestamp()}`;
  try {
    fs.copyFileSync(file, dest);
    return dest;
  } catch {
    return null;
  }
}

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, 'utf8'));
}

function writeJsonAtomic(file, data) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const tmp = `${file}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(data, null, 2), 'utf8');
  fs.renameSync(tmp, file);
}

// Back up the current file only when it is valid JSON, so a damaged file
// never replaces a known-good .bak.
function backupIfValid(file) {
  try {
    if (!fs.existsSync(file)) return;
    readJson(file);
    fs.copyFileSync(file, `${file}.bak`);
  } catch { /* keep the existing backup */ }
}

module.exports = { preserveCorrupt, readJson, writeJsonAtomic, backupIfValid };
