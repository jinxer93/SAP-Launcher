// Regenerates schedule-fixture.json from the renderer's schedule-date.js so the
// Rust port can be checked against the JS behaviour: node gen-schedule-fixture.js
const path = require('path');
const fs = require('fs');
const SD = require(path.join(__dirname, '..', '..', 'ui', 'schedule-date.js'));

let seed = 20261218;
const rnd = n => { seed = (seed * 1103515245 + 12345) % 2147483648; return seed % n; };
const units = SD.UNITS;
const iso = (y, m, d) => SD.isoOf(new Date(y, m, d));
const cases = [];
// Month-end and leap-day starts are the interesting edge cases; mix them in.
const specialDays = [28, 29, 30, 31];
while (cases.length < 600) {
  const sy = 2020 + rnd(8), sm = rnd(12);
  const sd = rnd(3) === 0 ? specialDays[rnd(4)] : 1 + rnd(28);
  const startDate = iso(sy, sm, sd);
  if (!SD.isIsoDate(startDate)) continue;
  const unit = units[rnd(4)];
  const every = rnd(5) === 0 ? 1 + rnd(40) : 1 + rnd(4);
  const offset = rnd(6) === 0 ? -rnd(60) : rnd(unit === 'years' ? 4000 : unit === 'months' ? 1500 : 400);
  const s = SD.parseIso(startDate);
  const today = SD.isoOf(new Date(s.getFullYear(), s.getMonth(), s.getDate() + offset));
  const schedule = { startDate, every, unit, enabled: true };
  cases.push({
    startDate, every, unit, today,
    latest: SD.latestOccurrence(schedule, today),
    next: SD.nextOccurrence(schedule, today)
  });
}
fs.writeFileSync(path.join(__dirname, 'schedule-fixture.json'), JSON.stringify(cases, null, 1));
console.log(`wrote ${cases.length} cases`);
