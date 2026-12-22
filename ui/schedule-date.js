// Shared calendar maths for recurring tasks. Loaded by the UI (plain
// script) and by the test fixture generator (CommonJS). schedule_date.rs must agree.
(function (root, factory) {
  if (typeof module === 'object' && module.exports) module.exports = factory();
  else root.ScheduleDate = factory();
})(typeof self !== 'undefined' ? self : this, function () {
  const UNITS = ['days', 'weeks', 'months', 'years'];
  const pad = n => String(n).padStart(2, '0');
  const isoOf = d => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;

  // Strictly accepts YYYY-MM-DD and returns a local-midnight Date, or null.
  function parseIso(s) {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(s || ''));
    if (!m) return null;
    const y = +m[1], mo = +m[2], d = +m[3];
    const c = new Date(y, mo - 1, d);
    return c.getFullYear() === y && c.getMonth() === mo - 1 && c.getDate() === d ? c : null;
  }
  const isIsoDate = s => Boolean(parseIso(s));

  // Whole days between two local dates, independent of DST.
  const daysBetween = (a, b) => Math.round(
    (Date.UTC(b.getFullYear(), b.getMonth(), b.getDate()) -
      Date.UTC(a.getFullYear(), a.getMonth(), a.getDate())) / 86400000
  );

  function addMonthsClamped(d, months) {
    const total = d.getFullYear() * 12 + d.getMonth() + months;
    const y = Math.floor(total / 12);
    const m = total - y * 12;
    const last = new Date(y, m + 1, 0).getDate();
    return new Date(y, m, Math.min(d.getDate(), last));
  }

  // The k-th occurrence (k >= 0) of a schedule, counting the start date as k = 0.
  function occurrenceAt(startIso, every, unit, k) {
    const start = parseIso(startIso);
    const n = Number(every);
    if (!start || !Number.isInteger(n) || n < 1 || !UNITS.includes(unit) || !Number.isInteger(k) || k < 0) return null;
    if (unit === 'days' || unit === 'weeks') {
      return new Date(start.getFullYear(), start.getMonth(), start.getDate() + k * n * (unit === 'weeks' ? 7 : 1));
    }
    return addMonthsClamped(start, k * n * (unit === 'years' ? 12 : 1));
  }

  // Index of the latest occurrence on or before today, or null if none.
  function occurrenceIndex(schedule, todayIso) {
    const start = parseIso(schedule && schedule.startDate);
    const today = parseIso(todayIso);
    const every = Number(schedule && schedule.every);
    const unit = schedule && schedule.unit;
    if (!start || !today || start > today || !Number.isInteger(every) || every < 1 || !UNITS.includes(unit)) return null;
    if (unit === 'days' || unit === 'weeks') {
      const step = every * (unit === 'weeks' ? 7 : 1);
      return Math.max(0, Math.floor(daysBetween(start, today) / step));
    }
    let k;
    if (unit === 'months') {
      k = Math.floor(((today.getFullYear() - start.getFullYear()) * 12 + (today.getMonth() - start.getMonth())) / every);
    } else {
      k = Math.floor((today.getFullYear() - start.getFullYear()) / every);
    }
    k = Math.max(0, k);
    // Clamping a short month (or 29 February) can put the candidate after today.
    while (k > 0 && occurrenceAt(schedule.startDate, every, unit, k) > today) k--;
    while (occurrenceAt(schedule.startDate, every, unit, k + 1) <= today) k++;
    return k;
  }

  function latestOccurrence(schedule, todayIso) {
    const k = occurrenceIndex(schedule, todayIso);
    if (k === null) return null;
    return isoOf(occurrenceAt(schedule.startDate, Number(schedule.every), schedule.unit, k));
  }

  // First occurrence on or after today (today itself counts), or null when disabled.
  function nextOccurrence(schedule, todayIso) {
    const start = parseIso(schedule && schedule.startDate);
    const today = parseIso(todayIso);
    if (!start || !today || !schedule || schedule.enabled === false) return null;
    if (start >= today) return isoOf(start);
    const k = occurrenceIndex(schedule, todayIso);
    if (k === null) return null;
    const current = occurrenceAt(schedule.startDate, Number(schedule.every), schedule.unit, k);
    if (isoOf(current) === todayIso) return isoOf(current);
    return isoOf(occurrenceAt(schedule.startDate, Number(schedule.every), schedule.unit, k + 1));
  }

  return { UNITS, isoOf, parseIso, isIsoDate, occurrenceAt, occurrenceIndex, latestOccurrence, nextOccurrence };
});
