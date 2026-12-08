const crypto = require('crypto');
const { latestOccurrence } = require('../shared/schedule-date');

// Adds one to-do instance for the latest due occurrence of each enabled
// schedule. A per-schedule watermark (lastTriggered) means an occurrence is
// never recreated, even after Clear completed removes its history.
// New instances go to the top of the list.
function sweep({ schedules, items, lastTriggered, today }) {
  const state = { ...(lastTriggered || {}) };
  const pending = new Set();
  const seen = new Set();
  for (const x of items) {
    if (!x || !x.scheduleId) continue;
    if (!x.completed) pending.add(x.scheduleId);
    if (x.occurrenceDate) seen.add(`${x.scheduleId}|${x.occurrenceDate}`);
  }

  const added = [];
  for (const s of schedules || []) {
    if (!s || !s.enabled) continue;
    const occurrence = latestOccurrence(s, today);
    if (!occurrence) continue;
    if (state[s.id] && state[s.id] >= occurrence) continue;

    // One pending instance per schedule is enough; advancing the watermark
    // keeps a long absence from producing a backlog.
    if (pending.has(s.id) || seen.has(`${s.id}|${occurrence}`)) {
      state[s.id] = occurrence;
      continue;
    }

    added.push({
      id: crypto.randomUUID(),
      text: s.text,
      completed: false,
      dueDate: occurrence,
      scheduleId: s.id,
      occurrenceDate: occurrence
    });
    pending.add(s.id);
    seen.add(`${s.id}|${occurrence}`);
    state[s.id] = occurrence;
  }

  const advanced = Object.keys(state).some(id => state[id] !== lastTriggered[id]) ||
    Object.keys(lastTriggered || {}).some(id => !(id in state));

  return {
    items: added.length ? [...added, ...items] : items,
    lastTriggered: state,
    added,
    advanced
  };
}

module.exports = { sweep };
