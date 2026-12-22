let launchers = [], todos = [], filter = 'open', settingsData, sortDue = false;
let display = { screenWidth: null, screenHeight: null, uiScale: 100 };
const $ = s => document.querySelector(s), status = $('#status'), launching = new Set();
const esc = v => String(v ?? '').replace(/[&<>'"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', "'": '&#39;', '"': '&quot;' }[c]));
const SD = window.ScheduleDate;
const errText = e => (e && e.message) || String(e);

let statusTimer;
function setStatus(text, kind = '', clearMs = 0) {
  clearTimeout(statusTimer);
  status.textContent = text || '';
  status.classList.toggle('ok', kind === 'ok');
  status.classList.toggle('err', kind === 'err');
  if (clearMs) statusTimer = setTimeout(() => {
    status.textContent = '';
    status.classList.remove('ok', 'err');
  }, clearMs);
}

const ACCENT_DEFAULTS = { RP1: 'red', RQ1: 'amber', RD1: 'green' };
const ACCENT_OPTIONS = [['red', 'Red'], ['amber', 'Amber'], ['green', 'Green'], ['blue', 'Blue'], ['purple', 'Purple'], ['slate', 'Slate']];
const DEFAULT_ACCENT = 'slate';
const accentOf = x => x.accent || ACCENT_DEFAULTS[x.system] || DEFAULT_ACCENT;
const accentSelect = selected => ACCENT_OPTIONS.map(([v, label]) =>
  `<option value="${v}" ${v === selected ? 'selected' : ''}>${label}</option>`).join('');

/* ---------- Resolution-aware scaling ----------
   All sizes in CSS are in rem, so changing the root font size rescales tiles, gaps,
   headings, panel width and controls together. Design reference: 1600 x 900 CSS px.
   Scale = min(configured screen / dpr, live window) / reference, times the optional UI scale. */
const REF_W = 1600, REF_H = 900;
function applyScale() {
  const dpr = window.devicePixelRatio || 1;
  const live = Math.min(innerWidth / REF_W, innerHeight / REF_H);
  let base = live;
  if (display.screenWidth && display.screenHeight) {
    base = Math.min(live, display.screenWidth / dpr / REF_W, display.screenHeight / dpr / REF_H);
  }
  const s = Math.max(0.6, Math.min(1.8, base * (display.uiScale || 100) / 100));
  const root = document.documentElement;
  root.style.fontSize = (16 * s).toFixed(2) + 'px';
  root.dataset.density = s < 0.85 ? 'compact' : s > 1.3 ? 'large' : 'regular';
}
window.addEventListener('resize', applyScale);

/* ---------- Launchers ---------- */
const tileDetail = x => `${x.credentialLabel || x.system}${x.transaction ? ' / ' + x.transaction : ' / Logon'}`;

function setLaunching(id, on) {
  const tile = document.querySelector(`.tile[data-id="${id}"]`);
  if (!tile) return;
  tile.disabled = on;
  tile.classList.toggle('launching', on);
  tile.setAttribute('aria-busy', on ? 'true' : 'false');
  const detail = tile.querySelector('.tile-detail');
  if (detail) detail.textContent = on ? 'Launching…' : tile.dataset.detail;
}

// sapshcut starts in milliseconds, so the tile stays busy a little longer:
// otherwise the second click of a double-click (or a repeated Enter) would
// start a second SAP session. SAP GUI takes about this long to appear anyway.
const LAUNCH_COOLDOWN_MS = 3000;
const sleep = ms => new Promise(r => setTimeout(r, ms));

async function launchTile(x) {
  if (launching.has(x.id)) return;   // ignore a second click/Enter while spawning
  launching.add(x.id);
  setLaunching(x.id, true);
  setStatus(`Launching ${x.label}…`);
  try {
    const r = await window.dashboard.launch(x.id);
    setStatus(`Opened ${r.label}`, 'ok', 4000);
    await sleep(LAUNCH_COOLDOWN_MS);
  } catch (e) {
    setStatus(errText(e), 'err', 8000);
  } finally {
    launching.delete(x.id);
    setLaunching(x.id, false);
  }
}

function renderLaunchers() {
  const q = $('#search').value.toLowerCase(), box = $('#tiles');
  box.innerHTML = '';
  launchers.filter(x => [x.label, x.system, x.client, x.group, x.transaction, x.credentialLabel].join(' ').toLowerCase().includes(q)).forEach(x => {
    const b = document.createElement('button');
    const busy = launching.has(x.id);
    b.type = 'button'; b.className = `tile accent-${accentOf(x)}` + (busy ? ' launching' : '');
    b.dataset.id = x.id;
    b.dataset.detail = tileDetail(x);
    b.dataset.accent = accentOf(x);
    b.disabled = busy;
    b.setAttribute('aria-busy', busy ? 'true' : 'false');
    b.innerHTML = `<b class="tile-name">${esc(x.label)}</b><span class="tile-detail">${busy ? 'Launching…' : esc(b.dataset.detail)}</span>`;
    b.onclick = e => { if (e.detail > 1) return; launchTile(x); };   // second click of a double-click
    box.appendChild(b);
  });
}

/* ---------- To-do ---------- */
let editingId = null, dragId = null, todoSaveVersion = 0, confirmingClear = false, todoSaving = false, todoDirty = false, todoSaveFailed = false;
const unsavedNew = new Set();   // ids added here that no successful save has included yet
const pad = n => String(n).padStart(2, '0');
const isoOf = d => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const fmtDue = iso => (iso ? iso.split('-').reverse().join('-') : '');
const isOverdue = x => !x.completed && Boolean(x.dueDate) && x.dueDate < isoOf(new Date());

// Items shown by the current status filter, optionally sorted by due date.
// Manual order is the stored array order, so drag reordering keeps working when
// sorting is off (the default).
function visibleTodos() {
  const list = todos.filter(x => filter === 'all' || (filter === 'done' ? x.completed : !x.completed) || x.id === editingId);
  if (!sortDue) return list;
  return list.slice().sort((a, b) =>
    (Number(a.completed) - Number(b.completed)) ||
    (a.dueDate || '9999-99-99').localeCompare(b.dueDate || '9999-99-99')
  );
}

// Accepts "dd", "dd-mm" or "dd-mm-yyyy" (separators - / .). Returns {value:'YYYY-MM-DD'|null} or {error}.
//  dd only    -> this month if the day is today or later, otherwise next month (skips months without that day)
//  dd-mm      -> this year, or next year if that date has already passed
function parseDue(raw, now = new Date()) {
  const s = String(raw || '').trim();
  if (!s) return { value: null };
  const bad = { error: 'Use dd, dd-mm or dd-mm-yyyy' };
  const m = s.match(/^(\d{1,2})(?:[-\/.](\d{1,2})(?:[-\/.](\d{4}|\d{2}))?)?$/);
  if (!m) return bad;
  const d = +m[1], mo = m[2] ? +m[2] : null;
  let y = m[3] ? +m[3] : null; if (y !== null && y < 100) y += 2000;
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const real = (yy, mm, dd) => { const c = new Date(yy, mm, dd); return c.getFullYear() === yy && c.getMonth() === mm && c.getDate() === dd ? c : null; };
  if (mo === null) {
    for (let i = 0; i < 14; i++) {
      const base = new Date(today.getFullYear(), today.getMonth() + i, 1);
      const c = real(base.getFullYear(), base.getMonth(), d);
      if (c && c >= today) return { value: isoOf(c) };
    }
    return bad;
  }
  if (y === null) {
    let c = real(today.getFullYear(), mo - 1, d);
    if (c && c < today) c = real(today.getFullYear() + 1, mo - 1, d);
    return c ? { value: isoOf(c) } : bad;
  }
  const c = real(y, mo - 1, d);
  return c ? { value: isoOf(c) } : bad;
}

const calIcon = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4"/></svg>';
const dateFieldHTML = (id, value) =>
  `<div class="datefield"><input ${id ? `id="${id}"` : ''} class="due" value="${esc(value)}" placeholder="dd or dd-mm-yyyy" autocomplete="off" inputmode="numeric" maxlength="10"><button type="button" class="pick" aria-label="Pick date">${calIcon}</button><input type="date" class="native" tabindex="-1" aria-hidden="true"></div>`;
function wireDateField(wrap) {
  const txt = wrap.querySelector('.due'), nat = wrap.querySelector('.native');
  txt.addEventListener('input', () => txt.setCustomValidity(''));
  wrap.querySelector('.pick').onclick = () => { nat.value = parseDue(txt.value).value || ''; try { nat.showPicker(); } catch { /* ignore */ } };
  nat.onchange = () => { if (nat.value) { txt.value = fmtDue(nat.value); txt.setCustomValidity(''); } };
}
function dueOrReport(input) {
  const p = parseDue(input.value);
  if (p.error) { input.setCustomValidity(p.error); input.reportValidity(); return null; }
  return p;
}

function moveTodo(targetId, after) {
  const from = todos.findIndex(t => t.id === dragId);
  if (from < 0 || dragId === targetId) return;
  const [item] = todos.splice(from, 1);
  let to = todos.findIndex(t => t.id === targetId);
  if (after) to++;
  todos.splice(to, 0, item);
  saveTodos();
}

// Keyboard reorder: swap with the previous/next task that is currently visible.
function moveTodoBy(id, delta) {
  const list = visibleTodos();
  const i = list.findIndex(t => t.id === id), j = i + delta;
  if (i < 0 || j < 0 || j >= list.length) return false;
  const from = todos.findIndex(t => t.id === id);
  const to = todos.findIndex(t => t.id === list[j].id);
  if (from < 0 || to < 0) return false;
  [todos[from], todos[to]] = [todos[to], todos[from]];
  saveTodos();
  return true;
}

function focusTodo(id, sel = '.edit') {
  const row = document.querySelector(`#todos .todo[data-id="${id}"]`);
  const el = row && row.querySelector(sel);
  el?.focus?.();
}

function ensureEmptyState() {
  const ul = $('#todos');
  if (ul.querySelector('.todo')) ul.querySelector('.empty')?.remove();
  else if (!ul.querySelector('.empty')) ul.innerHTML = '<li class="empty">Nothing to see here.</li>';
}

function removeRow(li) {
  const next = li.nextElementSibling?.classList.contains('todo') ? li.nextElementSibling
    : li.previousElementSibling?.classList.contains('todo') ? li.previousElementSibling : null;
  li.remove();
  ensureEmptyState();
  if (next && next.isConnected) (next.querySelector('.edit') || next.querySelector('input[type="checkbox"]'))?.focus();
  else $('#todoText')?.focus();
}

function viewRow(li, x) {
  const overdue = isOverdue(x);
  li.className = 'todo' + (x.completed ? ' done' : '') + (overdue ? ' overdue' : '') + (sortDue ? ' no-grip' : '');
  li.innerHTML = `${sortDue ? '' : '<button type="button" class="grip" title="Drag, or press ↑/↓ to reorder" aria-label="Reorder task">⋮⋮</button>'}<input type="checkbox" ${x.completed ? 'checked' : ''} aria-label="${esc(x.text)}"><div class="body"><span class="text">${esc(x.text)}</span>${x.scheduleId ? '<span class="repeat-tag" title="Repeating task">↻ Repeats</span>' : ''}${x.dueDate ? `<small>${overdue ? 'Overdue · ' : 'Due '}${esc(fmtDue(x.dueDate))}</small>` : ''}</div><div class="row-actions"><button type="button" class="edit">Edit</button></div>`;
  li.querySelector('input').onchange = async e => {
    // Persisting swaps the todo objects, so resolve the live row by id instead
    // of mutating the object captured when this row was rendered.
    const item = todos.find(t => t.id === x.id) || x;
    item.completed = e.target.checked;
    const staysVisible = filter === 'all' || (filter === 'done' ? item.completed : !item.completed);
    if (!staysVisible) {
      await persistTodos();
      removeRow(li);
      return;
    }
    await persistTodos();
    if (sortDue && filter === 'all') {
      renderTodos();
      focusTodo(item.id, 'input[type="checkbox"]');
    } else {
      const updated = todos.find(t => t.id === item.id) || item;
      viewRow(li, updated);   // patch this row only; keep focus and scroll
      li.querySelector('input')?.focus();
    }
  };
  const startEdit = () => { editingId = x.id; renderTodos(); const t = $('#todos .edit-text'); t?.focus(); t?.select(); };
  li.querySelector('.edit').onclick = startEdit;
  li.querySelector('.text').ondblclick = startEdit;
  // drag & drop reorder (only when manual ordering is active and only from the grip)
  const grip = li.querySelector('.grip');
  if (grip) {
    grip.onmousedown = () => { li.draggable = true; };
    grip.addEventListener('keydown', e => {
      if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
      e.preventDefault();
      moveTodoBy(x.id, e.key === 'ArrowUp' ? -1 : 1);
    });
    li.addEventListener('dragstart', e => { dragId = x.id; e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', x.id); li.classList.add('dragging'); });
    li.addEventListener('dragend', () => { dragId = null; li.draggable = false; document.querySelectorAll('.dragging,.drop-before,.drop-after').forEach(n => n.classList.remove('dragging', 'drop-before', 'drop-after')); });
    li.addEventListener('dragover', e => {
      if (!dragId || dragId === x.id) return;
      e.preventDefault();
      const r = li.getBoundingClientRect(), after = e.clientY > r.top + r.height / 2;
      li.classList.toggle('drop-after', after); li.classList.toggle('drop-before', !after);
    });
    li.addEventListener('dragleave', () => li.classList.remove('drop-before', 'drop-after'));
    li.addEventListener('drop', e => {
      if (!dragId) return;
      e.preventDefault();
      const r = li.getBoundingClientRect();
      moveTodo(x.id, e.clientY > r.top + r.height / 2);
    });
  }
}

function editRow(li, x) {
  li.className = 'todo editing' + (isOverdue(x) ? ' overdue' : '');
  li.innerHTML = `<input type="checkbox" disabled ${x.completed ? 'checked' : ''}><div class="editor"><input class="edit-text" maxlength="300" value="${esc(x.text)}">${dateFieldHTML('', fmtDue(x.dueDate))}<div class="row-actions"><button type="button" class="delete">Delete</button><button type="button" class="save">Save</button><button type="button" class="secondary cancel">Cancel</button></div></div>`;
  wireDateField(li.querySelector('.datefield'));
  const txt = li.querySelector('.edit-text'), due = li.querySelector('.due');
  const save = async () => {
    const text = txt.value.trim();
    if (!text) { txt.focus(); return; }
    const p = dueOrReport(due); if (!p) return;
    const id = x.id;
    const item = todos.find(t => t.id === id) || x;
    item.text = text; item.dueDate = p.value; editingId = null;   // empty date field removes the due date
    await persistTodos();
    const updated = todos.find(t => t.id === id) || item;
    // Editing cannot change completion, but the row may no longer match the filter.
    if (filter !== 'all' && (filter === 'done' ? !updated.completed : updated.completed)) {
      removeRow(li);
      return;
    }
    if (sortDue) { renderTodos(); focusTodo(id, '.edit'); }
    else { viewRow(li, updated); li.querySelector('.edit')?.focus(); }
  };
  const cancel = () => { const id = x.id; editingId = null; renderTodos(); focusTodo(id, '.edit'); };
  li.querySelector('.delete').onclick = async () => {
    todos = todos.filter(t => t.id !== x.id);
    editingId = null;
    await persistTodos();
    removeRow(li);
  };
  li.querySelector('.save').onclick = save;
  li.querySelector('.cancel').onclick = cancel;
  li.addEventListener('keydown', e => { if (e.key === 'Enter' && e.target.tagName === 'INPUT') { e.preventDefault(); save(); } else if (e.key === 'Escape') { e.stopPropagation(); cancel(); } });
}

function renderTodos() {
  const ul = $('#todos');
  const scrollTop = ul.scrollTop;
  const active = document.activeElement;
  const row = active && active.closest ? active.closest('.todo') : null;
  const focusId = row ? row.dataset.id : null;
  const focusSel = row && active
    ? (active.matches('input[type="checkbox"]') ? 'input[type="checkbox"]'
      : active.classList.contains('grip') ? '.grip'
      : active.classList.contains('edit-text') ? '.edit-text'
      : active.classList.contains('due') ? '.due'
      : active.classList.contains('pick') ? '.pick'
      : active.classList.contains('edit') ? '.edit'
      : active.classList.contains('delete') ? '.delete'
      : active.classList.contains('save') ? '.save'
      : active.classList.contains('cancel') ? '.cancel' : null)
    : null;

  // A redraw (sync, scheduled task, another row) must not lose what is being typed.
  const editing = ul.querySelector('.todo.editing');
  const draft = editing && editing.dataset.id === editingId
    ? { text: editing.querySelector('.edit-text').value, due: editing.querySelector('.due').value } : null;
  const caret = draft && focusSel && active.matches('.edit-text,.due') ? [active.selectionStart, active.selectionEnd] : null;

  ul.innerHTML = '';
  const list = visibleTodos();
  if (!list.length) {
    ul.innerHTML = '<li class="empty">Nothing to see here.</li>';
    ul.scrollTop = scrollTop;
    updateTodoFoot();
    return;
  }
  list.forEach(x => {
    const li = document.createElement('li');
    li.dataset.id = x.id;
    (x.id === editingId ? editRow : viewRow)(li, x);
    if (draft && x.id === editingId) {
      li.querySelector('.edit-text').value = draft.text;
      li.querySelector('.due').value = draft.due;
    }
    ul.appendChild(li);
  });
  ul.scrollTop = scrollTop;
  if (focusId) {
    const target = document.querySelector(`#todos .todo[data-id="${focusId}"]`);
    const el = focusSel && target ? target.querySelector(focusSel) : null;
    (el || (focusSel ? null : target))?.focus?.({ preventScroll: true });
    if (el && caret) el.setSelectionRange(...caret);
  }
  updateTodoFoot();
}

function updateTodoFoot() {
  const foot = $('#todoFoot');
  if (!foot) return;
  const done = todos.filter(t => t.completed).length;
  if (!done || filter === 'open') {
    confirmingClear = false;
    foot.innerHTML = '';
    return;
  }
  if (!confirmingClear) {
    foot.innerHTML = '<button type="button" id="clearDone" class="secondary">Clear completed</button>';
    $('#clearDone').onclick = () => {
      confirmingClear = true;
      updateTodoFoot();
      $('#todoFoot .confirm-clear')?.focus();
    };
    return;
  }
  foot.innerHTML = `<div class="confirm-bar"><span>Clear ${done} completed task${done === 1 ? '' : 's'}?</span>` +
    `<button type="button" class="secondary cancel-clear">Cancel</button><button type="button" class="danger confirm-clear">Clear</button></div>`;
  foot.querySelector('.cancel-clear').onclick = () => {
    confirmingClear = false;
    updateTodoFoot();
    $('#clearDone')?.focus();
  };
  foot.querySelector('.confirm-clear').onclick = async () => {
    confirmingClear = false;
    todos = todos.filter(t => !t.completed);
    if (!todos.some(t => t.id === editingId)) editingId = null;
    await saveTodos();
    $('#todoText')?.focus();
  };
}

// Adopt the server copy without swapping object identities, so row handlers
// that captured a todo object keep mutating the item that is actually stored.
function mergeSavedTodos(saved) {
  const current = new Map(todos.map(t => [t.id, t]));
  todos = saved.map(s => {
    const cur = current.get(s.id);
    return cur ? Object.assign(cur, s) : s;
  });
}
// Coalescing save pump: mark the list dirty, run at most one save at a time,
// and save again if more changes arrived while that save was in flight.
// Quick tick/untick bursts are all captured and never dropped.
// A failed save is reported, not thrown: the change stays on screen and the
// next save includes it.
async function persistTodos() {
  todoDirty = true;
  todoSaveVersion++;
  if (todoSaving) { updateTodoFoot(); return; }
  todoSaving = true;
  try {
    while (todoDirty) {
      todoDirty = false;
      const revision = todoSaveVersion;
      const snapshot = todos.map(t => ({ ...t }));
      let saved;
      try {
        saved = await window.dashboard.saveTodos(snapshot);
      } catch (err) {
        todoDirty = true;   // keep the pending change so a later save retries it
        todoSaveFailed = true;
        setStatus(`To-do list not saved: ${errText(err)}`, 'err');
        updateTodoFoot();
        return;
      }
      snapshot.forEach(t => unsavedNew.delete(t.id));
      if (todoSaveFailed) {
        todoSaveFailed = false;
        setStatus('To-do list saved', 'ok', 4000);
      }
      // Only adopt the server copy if nothing changed while this save ran.
      if (!todoDirty && revision === todoSaveVersion) {
        mergeSavedTodos(saved);
        updateTodoFoot();
      }
    }
  } finally {
    todoSaving = false;
  }
}
async function saveTodos() { await persistTodos(); renderTodos(); }

/* ---------- Settings ---------- */
let settingsTimer, sapCheckTimer, tileDragId = null, tileUndo = null, undoTimer = null, savingSettings = false;
let confirmingTileId = null, confirmingCredId = null, confirmingScheduleId = null, confirmingClose = false;
let baseConfig = '', baseCredentials = '', baseSchedules = '';
const settingsMsg = (t, kind = '', clearMs = 0) => {
  clearTimeout(settingsTimer);
  const el = $('#settingsStatus');
  el.textContent = t || '';
  el.classList.toggle('ok', kind === 'ok');
  el.classList.toggle('err', kind === 'err');
  if (clearMs) settingsTimer = setTimeout(() => {
    el.textContent = '';
    el.classList.remove('ok', 'err');
  }, clearMs);
};
const field = (cls, label, inner) => `<label class="f ${cls}"><span>${label}</span>${inner}</label>`;
// A tile's sapshcut GUI parameter is edited as two fields and stored as one
// string: /H/<application server>/S/32<instance> (instance 01 = port 3201).
// Other forms (SAP router strings, non-32xx ports) are kept as they are
// unless the fields are edited.
const GUI_PARM_RE = /^\/H\/[A-Za-z0-9.-]+\/S\/\d+$/;   // same rule as config.rs
function parseGuiParm(g) {
  const m = /^\/H\/([^/]*)\/S\/32(\d*)$/.exec(g || '');
  if (m) return { server: m[1], instance: m[2] };
  const host = /^\/H\/([^/]*)\//.exec(g || '');
  return { server: host ? host[1] : '', instance: '' };
}
function buildGuiParm(server, instance) {
  const sv = String(server || '').trim(), inst = String(instance || '').trim();
  if (!sv && !inst) return null;
  // A missing instance leaves no port, so the save check below rejects it.
  return `/H/${sv}/S/${inst ? '32' + inst.padStart(2, '0') : ''}`;
}
const numOrNull = v => (String(v).trim() === '' ? null : Math.round(Number(v)));

const configSnapshot = () => JSON.stringify({
  sapshcutPath: $('#sapPath').value.trim(),
  display: { screenWidth: numOrNull($('#screenW').value), screenHeight: numOrNull($('#screenH').value), uiScale: numOrNull($('#uiScale').value) },
  launchers: settingsData.launchers,
  syncPrefs: readSyncPrefs()
});
const credsSnapshot = () => JSON.stringify(settingsData.credentials
  .map(c => ({ id: c.id, label: c.label, userId: c.userId, password: c.password }))
  .sort((a, b) => a.id.localeCompare(b.id)));
const schedulesSnapshot = () => JSON.stringify((settingsData.schedules || [])
  .map(s => ({ id: s.id, text: s.text, every: Number(s.every) || 0, unit: s.unit, startDate: s.startDate, enabled: Boolean(s.enabled) }))
  .sort((a, b) => a.id.localeCompare(b.id)));
const settingsDirty = () => Boolean(baseConfig) && (configSnapshot() !== baseConfig || credsSnapshot() !== baseCredentials || schedulesSnapshot() !== baseSchedules);
function rebaseAll() { baseConfig = configSnapshot(); baseCredentials = credsSnapshot(); baseSchedules = schedulesSnapshot(); }
function syncSaveButton() {
  const btn = $('#saveSettings');
  if (!btn) return;
  btn.hidden = !settingsDirty();
  btn.disabled = savingSettings;
}
function rebaseCredential(c) {
  const base = JSON.parse(baseCredentials || '[]');
  const entry = { id: c.id, label: c.label, userId: c.userId, password: '' };
  const i = base.findIndex(b => b.id === c.id);
  if (i >= 0) base[i] = entry; else base.push(entry);
  base.sort((a, b) => a.id.localeCompare(b.id));
  baseCredentials = JSON.stringify(base);
}
function dropCredentialBaseline(id) {
  baseCredentials = JSON.stringify(JSON.parse(baseCredentials || '[]').filter(b => b.id !== id));
  // Removing a credential also clears it from tiles in the main process, so keep
  // the config baseline in step without discarding other unsaved edits.
  const base = JSON.parse(baseConfig || '{}');
  if (Array.isArray(base.launchers)) base.launchers.forEach(t => { if (t.credentialId === id) t.credentialId = null; });
  if (baseConfig) baseConfig = JSON.stringify(base);
}

function drawSettings() {
  $('#sapPath').value = settingsData.sapshcutPath;
  const d = settingsData.display;
  $('#screenW').value = d.screenWidth ?? '';
  $('#screenH').value = d.screenHeight ?? '';
  $('#uiScale').value = d.uiScale ?? 100;
  drawTiles();
  drawCredentials();
  drawSchedules();
  drawSyncCard();
  syncSaveButton();
}

function credentialOptions(selected) {
  const saved = settingsData.credentials.filter(c => c.saved);
  return `<option value="">— none selected —</option>` +
    saved.map(c => `<option value="${esc(c.id)}" ${c.id === selected ? 'selected' : ''}>${esc(c.savedLabel)}</option>`).join('');
}

function clearTileUndo() {
  clearTimeout(undoTimer);
  tileUndo = null;
  const n = $('#tileNotice');
  n.hidden = true; n.innerHTML = '';
}

function showTileUndo(item, index) {
  tileUndo = { item, index };
  const n = $('#tileNotice');
  n.hidden = false;
  n.innerHTML = `Removed “${esc(item.label)}”. <button type="button" class="undo">Undo</button>`;
  n.querySelector('.undo').onclick = () => {
    if (!tileUndo) return;
    settingsData.launchers.splice(Math.min(tileUndo.index, settingsData.launchers.length), 0, tileUndo.item);
    settingsData.launchers.forEach((t, i) => { t.order = i + 1; });
    clearTileUndo();
    drawTiles();
  };
  clearTimeout(undoTimer);
  undoTimer = setTimeout(clearTileUndo, 10000);
}

function drawTiles() {
  const box = $('#tileEditor'); box.innerHTML = '';
  settingsData.launchers.sort((a, b) => a.order - b.order);
  const count = settingsData.launchers.length;
  settingsData.launchers.forEach((x, i) => {
    const row = document.createElement('div');
    row.className = 'row-card tile-card';
    row.dataset.tileId = x.id;
    const confirming = confirmingTileId === x.id;
    const gp = parseGuiParm(x.guiParm);
    row.innerHTML =
      `<div class="tile-accent-line accent-${accentOf(x)}" aria-hidden="true"></div>` +
      `<div class="grid">` +
        `<div class="row-tools"><span class="grip" title="Drag to reorder" aria-hidden="true">⋮⋮</span>` +
          `<button type="button" class="secondary up" title="Move up" aria-label="Move ${esc(x.label)} up" ${i === 0 ? 'disabled' : ''}>↑</button>` +
          `<button type="button" class="secondary down" title="Move down" aria-label="Move ${esc(x.label)} down" ${i === count - 1 ? 'disabled' : ''}>↓</button>` +
        `</div>` +
        field('s4', 'Name', `<input data-k="label" value="${esc(x.label)}" placeholder="Tile name" maxlength="40">`) +
        field('s2', 'System', `<input data-k="system" value="${esc(x.system)}" placeholder="RP1" maxlength="10">`) +
        field('s2', 'Client', `<input data-k="client" value="${esc(x.client)}" placeholder="500" maxlength="3">`) +
        field('s2', 'Accent', `<select data-k="accent">${accentSelect(accentOf(x))}</select>`) +
        field('s2', 'Credential', `<select data-k="credentialId">${credentialOptions(x.credentialId)}</select>`) +
        field('s3', 'Transaction', `<input data-k="transaction" value="${esc(x.transaction || '')}" placeholder="Optional T-code">`) +
        field('s3', 'Application server', `<input data-gp="server" value="${esc(gp.server)}" placeholder="10.0.0.1" maxlength="100" title="${esc(x.guiParm || '')}">`) +
        field('s1', 'Instance', `<input data-gp="instance" value="${esc(gp.instance)}" placeholder="00" maxlength="2" inputmode="numeric" title="${esc(x.guiParm || '')}">`) +
        `<div class="actions s4"><div class="tile-actions"><label class="check"><input data-k="enabled" type="checkbox" ${x.enabled ? 'checked' : ''}> Enabled</label><button type="button" class="secondary dup">Duplicate</button><button type="button" class="delete" ${confirming ? 'disabled' : ''}>Remove</button></div></div>` +
      `</div>` +
      (confirming ? `<div class="confirm-bar"><span>Remove “${esc(x.label)}”?</span><button type="button" class="secondary cancel-remove">Cancel</button><button type="button" class="danger confirm-remove">Remove</button></div>` : '');
    // The accent line at the top of the box updates as the accent changes.
    const serverEl = row.querySelector('[data-gp="server"]'), instanceEl = row.querySelector('[data-gp="instance"]');
    const syncGuiParm = () => {
      x.guiParm = buildGuiParm(serverEl.value, instanceEl.value);
      serverEl.title = instanceEl.title = x.guiParm || '';
    };
    serverEl.addEventListener('input', syncGuiParm);
    instanceEl.addEventListener('input', syncGuiParm);
    const accentLine = row.querySelector('.tile-accent-line');
    const refreshAccentLine = () => { accentLine.className = `tile-accent-line accent-${accentOf(x)}`; };
    row.querySelectorAll('[data-k]').forEach(el => {
      const k = el.dataset.k;
      const handler = () => {
        if (el.type === 'checkbox') x[k] = el.checked;
        else if (k === 'system') {
          const prevDefault = ACCENT_DEFAULTS[x.system] || DEFAULT_ACCENT;
          el.value = el.value.toUpperCase();
          const sys = el.value.trim();
          if (!x.accent || x.accent === prevDefault) {
            x.accent = ACCENT_DEFAULTS[sys] || DEFAULT_ACCENT;
            row.querySelector('[data-k="accent"]').value = x.accent;
          }
          x[k] = sys;
        }
        else if (k === 'transaction') { el.value = el.value.toUpperCase(); x[k] = el.value.trim(); }
        else if (k === 'credentialId') x[k] = el.value || null;
        else x[k] = el.value;
        refreshAccentLine();
      };
      el.addEventListener(el.tagName === 'SELECT' || el.type === 'checkbox' ? 'change' : 'input', handler);
    });

    const move = delta => {
      const at = settingsData.launchers.indexOf(x), to = at + delta;
      if (to < 0 || to >= settingsData.launchers.length) return;
      const [item] = settingsData.launchers.splice(at, 1);
      settingsData.launchers.splice(to, 0, item);
      settingsData.launchers.forEach((t, j) => { t.order = j + 1; });
      clearTileUndo();
      drawTiles();
      document.querySelector(`.tile-card[data-tile-id="${x.id}"] .${delta < 0 ? 'up' : 'down'}`)?.focus();
    };
    row.querySelector('.up').onclick = () => move(-1);
    row.querySelector('.down').onclick = () => move(1);
    row.querySelector('.dup').onclick = () => {
      const at = settingsData.launchers.indexOf(x);
      settingsData.launchers.splice(at + 1, 0, { ...x, id: `tile-${crypto.randomUUID().slice(0, 8)}`, label: `${x.label} (copy)`.slice(0, 40) });
      settingsData.launchers.forEach((t, j) => { t.order = j + 1; });
      clearTileUndo();
      drawTiles();
    };
    row.querySelector('.delete').onclick = () => {
      confirmingTileId = x.id;
      drawTiles();
      document.querySelector(`.tile-card[data-tile-id="${x.id}"] .confirm-remove`)?.focus();
    };
    if (confirming) {
      row.querySelector('.cancel-remove').onclick = () => {
        confirmingTileId = null;
        drawTiles();
        document.querySelector(`.tile-card[data-tile-id="${x.id}"] .delete`)?.focus();
      };
      row.querySelector('.confirm-remove').onclick = () => {
        const at = settingsData.launchers.indexOf(x);
        if (at < 0) return;
        const [item] = settingsData.launchers.splice(at, 1);
        settingsData.launchers.forEach((t, j) => { t.order = j + 1; });
        confirmingTileId = null;
        drawTiles();
        showTileUndo(item, at);
      };
    }

    const grip = row.querySelector('.grip');
    grip.onmousedown = () => { row.draggable = true; };
    row.addEventListener('mouseup', () => { row.draggable = false; });
    row.addEventListener('dragstart', e => {
      tileDragId = x.id;
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', x.id);
      row.classList.add('dragging');
    });
    row.addEventListener('dragend', () => {
      tileDragId = null; row.draggable = false;
      document.querySelectorAll('.tile-card.dragging,.tile-card.drop-before,.tile-card.drop-after')
        .forEach(n => n.classList.remove('dragging', 'drop-before', 'drop-after'));
    });
    row.addEventListener('dragover', e => {
      if (!tileDragId || tileDragId === x.id) return;
      e.preventDefault();
      const r = row.getBoundingClientRect(), after = e.clientY > r.top + r.height / 2;
      row.classList.toggle('drop-after', after);
      row.classList.toggle('drop-before', !after);
    });
    row.addEventListener('dragleave', () => row.classList.remove('drop-before', 'drop-after'));
    row.addEventListener('drop', e => {
      if (!tileDragId || tileDragId === x.id) return;
      e.preventDefault();
      const from = settingsData.launchers.findIndex(t => t.id === tileDragId);
      if (from < 0) return;
      const [item] = settingsData.launchers.splice(from, 1);
      let to = settingsData.launchers.findIndex(t => t.id === x.id);
      if (e.clientY > row.getBoundingClientRect().top + row.getBoundingClientRect().height / 2) to++;
      settingsData.launchers.splice(to, 0, item);
      settingsData.launchers.forEach((t, j) => { t.order = j + 1; });
      tileDragId = null;
      clearTileUndo();
      drawTiles();
    });

    box.appendChild(row);
  });
  if (!settingsData.launchers.length) box.innerHTML = '<p class="hint">No tiles yet. Use Add tile.</p>';
  syncSaveButton();
}

const credDirty = c => !c.saved || Boolean(c.password) ||
  (c.label || '').trim() !== (c.savedLabel || '') ||
  (c.userId || '').trim() !== (c.savedUserId || '');

function drawCredentials() {
  const box = $('#credentialEditor'); box.innerHTML = '';
  if (confirmingCredId && !settingsData.credentials.some(c => c.id === confirmingCredId)) confirmingCredId = null;
  settingsData.credentials.forEach(c => {
    const row = document.createElement('div');
    row.className = 'row-card';
    row.dataset.credId = c.id;
    const confirming = confirmingCredId === c.id;
    const used = settingsData.launchers.filter(t => t.credentialId === c.id).map(t => t.label || 'Untitled tile');
    row.innerHTML =
      `<div class="cred-grid">` +
        field('cred-field cred-label', 'Label', `<input data-k="label" value="${esc(c.label)}" placeholder="e.g. RP1 production" maxlength="40">`) +
        field('cred-field cred-user', 'User ID', `<input data-k="userId" value="${esc(c.userId)}" placeholder="User ID" autocomplete="off">`) +
        `<label class="f cred-field cred-password"><span>Password</span><input data-k="password" type="password" value="${esc(c.password)}" placeholder="${c.saved ? 'Leave empty to keep current' : 'Password'}" autocomplete="new-password"></label>` +
        `<div class="actions cred-actions"><span class="cred-state"></span><button type="button" class="credSave">${c.saved ? 'Update' : 'Save'}</button><button type="button" class="delete credRemove" ${confirming ? 'disabled' : ''}>Remove</button></div>` +
      `</div>` +
      (confirming ? `<div class="confirm-bar"><span>Remove ${c.saved ? `saved credential “${esc(c.savedLabel)}”` : 'this unsaved credential'}?` +
        (used.length ? ` Used by: ${used.map(u => esc(u)).join(', ')}. Those tiles will have no credential.` : '') +
        `</span><button type="button" class="secondary cancel-remove">Cancel</button><button type="button" class="danger confirm-remove">Remove</button></div>` : '');
    const badge = row.querySelector('.cred-state');
    const saveBtn = row.querySelector('.credSave');
    const refresh = () => {
      const dirty = credDirty(c);
      badge.className = `cred-state ${!c.saved ? 'new' : dirty ? 'dirty' : 'saved'}`;
      badge.textContent = !c.saved ? 'Not saved' : dirty ? 'Unsaved changes' : 'Saved';
      saveBtn.hidden = !dirty;   // only offer Update/Save when there is something to save
    };
    row.querySelectorAll('[data-k]').forEach(el => el.addEventListener('input', () => { c[el.dataset.k] = el.value; refresh(); }));
    refresh();

    row.querySelector('.credSave').onclick = async () => {
      try {
        await window.dashboard.saveCredential({ id: c.id, label: c.label, username: c.userId, password: c.password });
        c.saved = true; c.password = ''; c.label = c.label.trim(); c.userId = c.userId.trim();
        c.savedLabel = c.label; c.savedUserId = c.userId;
        rebaseCredential(c);
        drawCredentials(); drawTiles();
        launchers = await window.dashboard.listLaunchers(); renderLaunchers();
        settingsMsg(`Credential "${c.label}" saved`, 'ok', 4000);
      } catch (e) { settingsMsg(errText(e), 'err', 8000); }
    };
    row.querySelector('.credRemove').onclick = () => {
      confirmingCredId = c.id;
      drawCredentials();
      document.querySelector(`#credentialEditor .row-card[data-cred-id="${c.id}"] .confirm-remove`)?.focus();
    };
    if (confirming) {
      row.querySelector('.cancel-remove').onclick = () => {
        confirmingCredId = null;
        drawCredentials();
        document.querySelector(`#credentialEditor .row-card[data-cred-id="${c.id}"] .credRemove`)?.focus();
      };
      const confirmBtn = row.querySelector('.confirm-remove'), cancelBtn = row.querySelector('.cancel-remove');
      confirmBtn.onclick = async () => {
        confirmBtn.disabled = cancelBtn.disabled = true;
        try {
          if (c.saved) {
            await window.dashboard.removeCredential(c.id);
            settingsData.launchers.forEach(x => { if (x.credentialId === c.id) x.credentialId = null; });
            dropCredentialBaseline(c.id);
            settingsMsg(`Credential "${c.savedLabel}" removed`, 'ok', 4000);
          }
          settingsData.credentials = settingsData.credentials.filter(z => z !== c);
          confirmingCredId = null;
          drawCredentials(); drawTiles();
          launchers = await window.dashboard.listLaunchers(); renderLaunchers();
        } catch (e) {
          confirmBtn.disabled = cancelBtn.disabled = false;
          settingsMsg(errText(e), 'err', 8000);
        }
      };
    }
    box.appendChild(row);
  });
  if (!settingsData.credentials.length) box.innerHTML = '<p class="hint">No credentials saved. Use Add credential.</p>';
  syncSaveButton();
}

function scheduleHint(s) {
  if (s.enabled === false) return 'Paused';
  if (!SD.isIsoDate(s.startDate) || !(Number(s.every) >= 1)) return 'Enter a start date and interval.';
  const next = SD.nextOccurrence({ ...s, every: Number(s.every) }, SD.isoOf(new Date()));
  return next ? `Next: ${fmtDue(next)}` : '';
}

function drawSchedules() {
  const box = $('#scheduleEditor');
  if (!box) return;
  box.innerHTML = '';
  if (confirmingScheduleId && !settingsData.schedules.some(s => s.id === confirmingScheduleId)) confirmingScheduleId = null;
  settingsData.schedules.forEach(s => {
    const row = document.createElement('div');
    row.className = 'row-card schedule-card';
    row.dataset.scheduleId = s.id;
    const confirming = confirmingScheduleId === s.id;
    row.innerHTML =
      `<div class="grid">` +
        field('s4', 'Task', `<input data-k="text" value="${esc(s.text)}" placeholder="Task to repeat" maxlength="300">`) +
        field('s2', 'Every', `<input data-k="every" type="number" min="1" max="999" step="1" value="${esc(s.every ?? 1)}">`) +
        field('s2', 'Unit', `<select data-k="unit">${SD.UNITS.map(u => `<option value="${u}" ${u === s.unit ? 'selected' : ''}>${u}</option>`).join('')}</select>`) +
        field('s2', 'Starts', dateFieldHTML(`schedule-start-${s.id}`, fmtDue(s.startDate))) +
        `<div class="actions s2"><div class="schedule-actions"><label class="check"><input data-k="enabled" type="checkbox" ${s.enabled ? 'checked' : ''}> Enabled</label><button type="button" class="delete" ${confirming ? 'disabled' : ''}>Remove</button></div></div>` +
      `</div>` +
      `<div class="schedule-foot"><small class="schedule-next"></small></div>` +
      (confirming ? `<div class="confirm-bar"><span>Remove scheduled task “${esc(s.text || 'Untitled')}”? Pending instances are removed; completed history is kept.</span><button type="button" class="secondary cancel-schedule">Cancel</button><button type="button" class="danger confirm-schedule">Remove</button></div>` : '');
    const hint = row.querySelector('.schedule-next');
    const refreshHint = () => { hint.textContent = scheduleHint(s); };
    refreshHint();
    const startWrap = row.querySelector('.datefield');
    wireDateField(startWrap);
    const startText = startWrap.querySelector('.due');
    const syncStart = () => {
      const p = parseDue(startText.value);
      s.startDate = p.value || '';
      refreshHint();
      syncSaveButton();
    };
    startText.addEventListener('input', syncStart);
    startWrap.querySelector('.native').addEventListener('change', () => setTimeout(syncStart, 0));
    row.querySelectorAll('[data-k]').forEach(el => {
      const k = el.dataset.k;
      const handler = () => {
        if (el.type === 'checkbox') s[k] = el.checked;
        else if (k === 'every') s.every = el.value === '' ? '' : Math.round(Number(el.value));
        else s[k] = el.value;
        refreshHint();
      };
      el.addEventListener(el.tagName === 'SELECT' || el.type === 'checkbox' ? 'change' : 'input', handler);
    });
    row.querySelector('.delete').onclick = () => {
      confirmingScheduleId = s.id;
      drawSchedules();
      document.querySelector(`#scheduleEditor .schedule-card[data-schedule-id="${s.id}"] .confirm-schedule`)?.focus();
    };
    if (confirming) {
      row.querySelector('.cancel-schedule').onclick = () => {
        confirmingScheduleId = null;
        drawSchedules();
        document.querySelector(`#scheduleEditor .schedule-card[data-schedule-id="${s.id}"] .delete`)?.focus();
      };
      row.querySelector('.confirm-schedule').onclick = () => {
        settingsData.schedules = settingsData.schedules.filter(z => z !== s);
        confirmingScheduleId = null;
        drawSchedules();
      };
    }
    box.appendChild(row);
  });
  if (!settingsData.schedules.length) box.innerHTML = '<p class="hint">No scheduled tasks yet. Use Add scheduled task.</p>';
  syncSaveButton();
}

async function checkSapPath() {
  const p = $('#sapPath').value.trim(), el = $('#sapPathCheck');
  if (!p) { el.textContent = ''; el.className = 'sap-check'; return; }
  let r;
  try { r = await window.dashboard.checkSapPath(p); }
  catch (e) { r = { ok: false, message: errText(e) }; }
  el.textContent = r.message;
  el.className = 'sap-check ' + (r.ok ? 'ok' : 'err');
}

function hideCloseConfirm() {
  const bar = $('#settingsConfirm');
  bar.hidden = true;
  bar.innerHTML = '';
  const actions = $('.dialog-actions');
  if (actions) actions.hidden = false;
}
function showCloseConfirm() {
  const bar = $('#settingsConfirm');
  bar.hidden = false;
  const actions = $('.dialog-actions');
  if (actions) actions.hidden = true;
  bar.innerHTML = '<span>Discard unsaved settings changes?</span>' +
    '<button type="button" class="secondary keep-editing">Keep editing</button>' +
    '<button type="button" class="danger discard-changes">Discard changes</button>';
  bar.querySelector('.keep-editing').onclick = () => {
    confirmingClose = false;
    hideCloseConfirm();
    const save = $('#saveSettings');
    (save && !save.hidden ? save : $('#closeSettings'))?.focus();
  };
  bar.querySelector('.discard-changes').onclick = () => doCloseSettings();
  bar.querySelector('.keep-editing').focus();
}
function doCloseSettings() {
  baseConfig = ''; baseCredentials = ''; baseSchedules = '';
  confirmingClose = false;
  hideCloseConfirm();
  $('#settings').close();
}
function closeSettings() {
  if (savingSettings) return false;
  if (confirmingClose) {
    // A second Close/Esc dismisses the warning. Only the Discard button discards.
    confirmingClose = false;
    hideCloseConfirm();
    $('#closeSettings')?.focus();
    return false;
  }
  if (!settingsDirty()) { doCloseSettings(); return true; }
  confirmingClose = true;
  showCloseConfirm();
  return false;
}

async function loadSettings() {
  const s = await window.dashboard.getSettings();
  settingsData = {
    ...s,
    credentials: s.credentials.map(c => ({ ...c, password: '', saved: true, savedLabel: c.label, savedUserId: c.userId })),
    schedules: (s.schedules || []).map(x => ({ ...x, every: Number(x.every) || 1 }))
  };
  settingsMsg('');
  clearTileUndo();
  confirmingTileId = null; confirmingCredId = null; confirmingScheduleId = null; confirmingClose = false;
  hideCloseConfirm();
  closeSyncSetup();
  drawSettings();
  rebaseAll();
  syncSaveButton();
}
$('#openSettings').onclick = async () => {
  await loadSettings();
  $('#settings').showModal();
  checkSapPath();
};
$('#addTile').onclick = () => {
  settingsData.launchers.push({ id: `tile-${crypto.randomUUID().slice(0, 8)}`, label: 'New tile', system: 'RP1', client: '500', guiParm: null, transaction: null, credentialId: null, accent: ACCENT_DEFAULTS.RP1, order: settingsData.launchers.length + 1, enabled: true });
  clearTileUndo();
  drawTiles();
  const name = document.querySelector('#tileEditor .tile-card:last-child [data-k="label"]');
  name?.focus(); name?.select();
};
$('#addCredential').onclick = () => {
  settingsData.credentials.push({ id: `cred-${crypto.randomUUID().slice(0, 8)}`, label: '', userId: '', password: '', saved: false, savedLabel: '', savedUserId: '' });
  drawCredentials();
};
$('#addSchedule').onclick = () => {
  settingsData.schedules.push({
    id: `sch-${crypto.randomUUID().slice(0, 8)}`,
    text: '',
    every: 1,
    unit: 'weeks',
    startDate: SD.isoOf(new Date()),
    enabled: true
  });
  drawSchedules();
  const input = document.querySelector('#scheduleEditor .schedule-card:last-child [data-k="text"]');
  input?.focus(); input?.select();
};
$('#detectScreen').onclick = () => {
  const dpr = window.devicePixelRatio || 1;
  $('#screenW').value = Math.round(screen.width * dpr);
  $('#screenH').value = Math.round(screen.height * dpr);
  syncSaveButton();
};
$('#settingsForm').onsubmit = async e => {
  e.preventDefault();
  if (savingSettings) return;
  if (!settingsDirty()) return;
  confirmingClose = false;
  hideCloseConfirm();
  settingsData.sapshcutPath = $('#sapPath').value.trim();
  settingsData.display = { screenWidth: numOrNull($('#screenW').value), screenHeight: numOrNull($('#screenH').value), uiScale: numOrNull($('#uiScale').value) ?? 100 };
  settingsData.launchers.forEach((x, i) => {
    x.order = i + 1;
    x.label = (x.label || '').trim();
    x.guiParm = (x.guiParm || '').trim() || null;
    x.transaction = (x.transaction || '').trim() || null;
    x.accent = accentOf(x);
  });
  settingsData.schedules.forEach(s => {
    s.text = (s.text || '').trim();
    s.every = Math.round(Number(s.every));
    s.enabled = Boolean(s.enabled);
  });
  const badSchedule = settingsData.schedules.find(s =>
    !s.text || !Number.isInteger(s.every) || s.every < 1 || s.every > 999 ||
    !SD.UNITS.includes(s.unit) || !SD.isIsoDate(s.startDate));
  if (badSchedule) {
    settingsMsg('Each scheduled task needs a name, a whole-number interval from 1 to 999, and a valid start date.', 'err', 0);
    const card = document.querySelector(`#scheduleEditor .schedule-card[data-schedule-id="${badSchedule.id}"]`);
    const target = card?.querySelector(!badSchedule.text ? '[data-k="text"]' : !SD.isIsoDate(badSchedule.startDate) ? '.due' : '[data-k="every"]');
    target?.focus();
    return;
  }
  const badTile = settingsData.launchers.find(x => x.guiParm && !GUI_PARM_RE.test(x.guiParm));
  if (badTile) {
    settingsMsg('Enter both Application server and Instance (00–99), or leave both empty.', 'err', 0);
    const card = document.querySelector(`#tileEditor .tile-card[data-tile-id="${badTile.id}"]`);
    const sv = card?.querySelector('[data-gp="server"]');
    const serverOk = sv && /^[A-Za-z0-9.-]+$/.test(sv.value.trim());
    card?.querySelector(serverOk ? '[data-gp="instance"]' : '[data-gp="server"]')?.focus();
    return;
  }
  savingSettings = true;
  const saveBtn = $('#saveSettings');
  // The Save button hides once everything is saved; remember whether it had focus.
  const saveHadFocus = document.activeElement === saveBtn;
  saveBtn.disabled = true;
  let credsSaved = false;
  try {
    const pathCheck = await window.dashboard.checkSapPath(settingsData.sapshcutPath);
    if (!pathCheck.ok) {
      const el = $('#sapPathCheck');
      el.textContent = pathCheck.message; el.className = 'sap-check err';
      settingsMsg(`SAP shortcut path: ${pathCheck.message}`, 'err', 0);
      return;
    }
    // Save settings also persists credential rows that are still marked unsaved.
    for (const c of settingsData.credentials) {
      if (!c.saved || credDirty(c)) {
        await window.dashboard.saveCredential({ id: c.id, label: c.label, username: c.userId, password: c.password });
        c.saved = true; c.password = ''; c.label = c.label.trim(); c.userId = c.userId.trim();
        c.savedLabel = c.label; c.savedUserId = c.userId;
        rebaseCredential(c);
        credsSaved = true;
      }
    }
    if (credsSaved) { drawCredentials(); drawTiles(); }
    const { credentials, sync, ...config } = settingsData;
    if (sync?.email) config.syncPrefs = readSyncPrefs();
    const res = await window.dashboard.saveSettings(config);
    if (sync?.email) sync.prefs = config.syncPrefs;
    display = res.display; applyScale();
    if (Array.isArray(res.todos)) { todos = res.todos; renderTodos(); }
    launchers = await window.dashboard.listLaunchers(); renderLaunchers();
    // Stay on Settings, like a credential's own Save: what was just saved
    // becomes the new baseline, so Save hides and Close leaves without asking.
    rebaseAll();
    settingsMsg('Settings saved', 'ok', 4000);
    if (saveHadFocus || document.activeElement === document.body) $('#closeSettings')?.focus();
  } catch (err) {
    if (credsSaved) { drawCredentials(); drawTiles(); }
    settingsMsg(errText(err), 'err', 8000);
  } finally {
    savingSettings = false;
    saveBtn.disabled = false;
    syncSaveButton();
  }
};
$('#settingsForm').addEventListener('input', syncSaveButton);
$('#settingsForm').addEventListener('change', syncSaveButton);
$('#closeSettings').onclick = () => closeSettings();
// The native dialog cancel event is not reliably cancelable, so
// intercept Escape itself. This lets Close/Esc ask before discarding.
window.addEventListener('keydown', e => {
  if (e.key !== 'Escape' || !$('#settings').open) return;
  e.preventDefault();
  closeSettings();
}, true);
$('#settings').addEventListener('cancel', e => { e.preventDefault(); closeSettings(); });
$('#sapPath').addEventListener('input', () => {
  const el = $('#sapPathCheck');
  clearTimeout(sapCheckTimer);
  if (!$('#sapPath').value.trim()) { el.textContent = ''; el.className = 'sap-check'; return; }
  el.textContent = 'Checking…';
  el.className = 'sap-check';
  sapCheckTimer = setTimeout(checkSapPath, 400);
});
$('#browseSapPath').onclick = async () => {
  const p = await window.dashboard.pickSapPath();
  if (p) {
    $('#sapPath').value = p;
    syncSaveButton();
    await checkSapPath();
  }
};

/* ---------- Cloud sync ---------- */
let syncStatus = null, syncBusy = false;
const SYNC_INTRO = $('#syncAccount').textContent;
const syncPrefInputs = () => [...document.querySelectorAll('#syncPrefs [data-pref]')];
function readSyncPrefs() {
  const o = {};
  syncPrefInputs().forEach(i => { o[i.dataset.pref] = i.checked; });
  return o;
}
const syncOn = () => Boolean(settingsData?.sync?.email);
function syncTime(iso) {
  const d = new Date(iso);
  if (!iso || isNaN(d)) return '';
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  return d.toDateString() === new Date().toDateString()
    ? time
    : `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })} ${time}`;
}
function syncStatusText(st) {
  if (!st || st.state === 'off') return 'Not set up';
  // "Last synced …" always leads, so it stays put while the state after it changes.
  const last = st.lastOk ? `Last synced ${syncTime(st.lastOk)}` : '';
  const now = st.state === 'ok' ? st.message : st.state === 'syncing' ? 'Syncing…' : st.message;
  return [last, now].filter(Boolean).join(' · ') || 'Synced';
}
function drawSyncStatus() {
  const st = syncStatus, icon = $('#syncIcon'), text = syncStatusText(st);
  icon.hidden = !st || st.state === 'off';
  icon.dataset.state = st ? st.state : 'off';
  icon.title = `Cloud sync: ${text}`;
  icon.setAttribute('aria-label', icon.title);
  const el = $('#syncStatusText');
  if (!el) return;
  el.textContent = text;
  el.classList.toggle('err', Boolean(st && st.state === 'error'));
}
function syncPrefsAvailability() {
  const on = syncOn();
  const tiles = $('#syncPrefs [data-pref="tiles"]').checked;
  syncPrefInputs().forEach(i => { i.disabled = !on || (i.dataset.pref === 'tileOrder' && !tiles); });
}
function drawSyncCard() {
  const s = settingsData.sync || {};
  syncPrefInputs().forEach(i => { i.checked = Boolean(s.prefs && s.prefs[i.dataset.pref]); });
  syncPrefsAvailability();
  $('#setupSync').textContent = syncOn() ? 'Change account…' : 'Set up sync…';
  $('#disableSync').hidden = !syncOn();
  $('#syncNow').disabled = !syncOn();
  // Signed in: the card speaks for itself, so the intro line is hidden.
  $('#syncAccount').textContent = SYNC_INTRO;
  $('#syncAccount').hidden = syncOn();
  drawSyncStatus();
}
function syncSetupMsg(t, kind = '') {
  const el = $('#syncSetupMsg');
  el.textContent = t || '';
  el.className = 'sap-check' + (kind ? ' ' + kind : '');
}
function closeSyncSetup() {
  $('#syncSetup').hidden = true;
  $('#syncPassword').value = '';
  $('#syncChoice').hidden = true;
  $('#syncChoice').innerHTML = '';
  $('#syncConnect').hidden = false;
  syncSetupMsg('');
}
function setSyncBusy(on) {
  syncBusy = on;
  ['#syncConnect', '#syncCancel', '#setupSync', '#disableSync'].forEach(sel => { $(sel).disabled = on; });
  $('#syncChoice').querySelectorAll('button').forEach(b => { b.disabled = on; });
}
async function connectSync(mode) {
  if (syncBusy) return;
  const d = {
    supabaseUrl: $('#syncUrl').value.trim(),
    publishableKey: $('#syncKey').value.trim(),
    email: $('#syncEmail').value.trim(),
    password: $('#syncPassword').value,
    mode: mode || null
  };
  setSyncBusy(true);
  syncSetupMsg('Connecting…');
  try {
    const r = await window.dashboard.setupSync(d);
    if (r && r.needsChoice) {
      syncSetupMsg('');
      showSyncChoice(r);
      return;
    }
    settingsData.sync = { ...(settingsData.sync || {}), email: d.email, supabaseUrl: d.supabaseUrl.replace(/\/+$/, ''), publishableKey: d.publishableKey };
    // Ticking the preferences now enabled must not mark Settings as changed.
    const before = settingsDirty();
    closeSyncSetup();
    drawSyncCard();
    if (!before) rebaseAll();
    syncSaveButton();
    settingsMsg('Cloud sync connected', 'ok', 4000);
    $('#syncNow').focus();
  } catch (e) {
    syncSetupMsg(errText(e), 'err');
  } finally {
    setSyncBusy(false);
  }
}
function showSyncChoice(r) {
  const bar = $('#syncChoice');
  const from = [r.device ? `from ${r.device}` : '', r.updatedAt ? `saved ${syncTime(r.updatedAt)}` : ''].filter(Boolean).join(', ');
  bar.innerHTML = `<span>The cloud already has SAP Launcher data${from ? ` (${esc(from)})` : ''}. How should this PC start?</span>` +
    '<button type="button" data-mode="merge">Merge both</button>' +
    '<button type="button" class="secondary" data-mode="cloud">Use cloud copy</button>' +
    '<button type="button" class="danger" data-mode="local">Replace cloud with this PC</button>';
  bar.hidden = false;
  $('#syncConnect').hidden = true;   // pick one of the choices (or Cancel)
  bar.querySelectorAll('[data-mode]').forEach(b => { b.onclick = () => connectSync(b.dataset.mode); });
  bar.querySelector('[data-mode="merge"]').focus();
}
$('#setupSync').onclick = () => {
  const s = settingsData.sync || {};
  $('#syncUrl').value = s.supabaseUrl || '';
  $('#syncKey').value = s.publishableKey || '';
  $('#syncEmail').value = s.email || '';
  $('#syncPassword').value = '';
  $('#syncPassword').placeholder = syncOn() ? 'Leave empty to keep the saved password' : '';
  $('#syncChoice').hidden = true;
  $('#syncConnect').hidden = false;
  syncSetupMsg('');
  $('#syncSetup').hidden = false;
  (syncOn() ? $('#syncPassword') : $('#syncUrl')).focus();
};
$('#syncCancel').onclick = () => { closeSyncSetup(); $('#setupSync').focus(); };
$('#syncConnect').onclick = () => connectSync(null);
// Enter in the setup fields connects instead of submitting Save settings.
$('#syncSetup').addEventListener('keydown', e => {
  if (e.key === 'Enter' && e.target.matches('input')) { e.preventDefault(); connectSync(null); }
});
$('#syncPrefs').addEventListener('change', syncPrefsAvailability);
$('#syncNow').onclick = async () => {
  try { syncStatus = await window.dashboard.syncNow(); drawSyncStatus(); }
  catch (e) { settingsMsg(errText(e), 'err', 8000); }
};
$('#disableSync').onclick = async () => {
  try {
    syncStatus = await window.dashboard.disableSync();
    settingsData.sync = { ...(settingsData.sync || {}), email: null };
    const before = settingsDirty();
    closeSyncSetup();
    drawSyncCard();
    if (!before) rebaseAll();
    syncSaveButton();
    settingsMsg('Cloud sync is off on this PC. The cloud copy was kept.', 'ok', 5000);
    $('#setupSync').focus();
  } catch (e) { settingsMsg(errText(e), 'err', 8000); }
};
window.dashboard.onSyncStatus?.(st => { syncStatus = st; drawSyncStatus(); });
// Tiles or settings changed on another PC.
window.dashboard.onLaunchersChanged?.(async () => {
  display = await window.dashboard.getDisplay(); applyScale();
  launchers = await window.dashboard.listLaunchers(); renderLaunchers();
  if (!$('#settings').open || savingSettings) return;
  if (!settingsDirty() && $('#syncSetup').hidden) {
    await loadSettings();
    checkSapPath();
    settingsMsg('Updated from another PC', 'ok', 4000);
  } else {
    settingsMsg('Tiles or settings changed on another PC; Save settings will overwrite those changes', 'err', 0);
  }
});

/* ---------- Wiring ---------- */
$('#settings').addEventListener('close', () => {
  // The close event can arrive after a quick reopen; keep the fresh baseline then.
  if ($('#settings').open) return;
  baseConfig = ''; baseCredentials = ''; baseSchedules = '';
  confirmingTileId = null; confirmingCredId = null; confirmingScheduleId = null; confirmingClose = false;
  hideCloseConfirm();
  $('#tiles .tile')?.focus();
});
$('#search').oninput = renderLaunchers;
$('#search').addEventListener('keydown', e => {
  if (e.key === 'Escape' && e.currentTarget.value) {
    e.currentTarget.value = '';
    renderLaunchers();
  }
});
$('#todoDateSlot').outerHTML = dateFieldHTML('todoDate', '');
wireDateField($('#todoForm .datefield'));
const syncTodoForm = () => $('#todoForm').classList.toggle('is-empty', !$('#todoText').value.trim());
$('#todoText').addEventListener('input', syncTodoForm);
syncTodoForm();
$('#todoForm').onsubmit = async e => {
  e.preventDefault();
  const text = $('#todoText').value.trim(); if (!text) return;
  const p = dueOrReport($('#todoDate')); if (!p) return;
  const id = crypto.randomUUID();
  unsavedNew.add(id);
  todos.push({ id, text, completed: false, dueDate: p.value });
  $('#todoText').value = ''; $('#todoDate').value = '';
  syncTodoForm();
  await saveTodos();
  $('#todoText').focus();
};
document.querySelectorAll('[data-filter]').forEach(b => b.onclick = () => {
  filter = b.dataset.filter;
  document.querySelectorAll('[data-filter]').forEach(x => x.classList.toggle('active', x === b));
  renderTodos();
});
$('#sortDue').onclick = e => {
  sortDue = !sortDue;
  const b = e.currentTarget;
  b.setAttribute('aria-pressed', String(sortDue));
  b.textContent = sortDue ? 'Sort: due date' : 'Sort: manual';
  b.title = sortDue ? 'Sorted by due date; drag reordering is off' : 'Manual order; drag the grip to reorder';
  renderTodos();
};
window.dashboard.onTodosChanged?.(payload => {
  if (!payload) return;
  if (Array.isArray(payload.items)) {
    // Keep the local object for rows that still exist (so ticks/edits that are
    // mid-save are not rolled back by the pushed snapshot), and adopt the pushed
    // membership/order so newly created scheduled instances appear.
    // A cloud sync payload carries edits made on another PC: copy them into
    // the local objects (keeping identities, like mergeSavedTodos).
    const local = new Map(todos.map(t => [t.id, t]));
    const pushed = new Set(payload.items.map(s => s.id));
    // Tasks added here whose save is still running (or failed) are not in the payload yet.
    const pendingNew = todos.filter(t => unsavedNew.has(t.id) && !pushed.has(t.id));
    todos = payload.items.map(s => {
      const cur = local.get(s.id);
      return cur ? (payload.cloud ? Object.assign(cur, s) : cur) : s;
    }).concat(pendingNew);
    todoSaveVersion++;                  // don't let an in-flight save overwrite this push
    if (todoSaving) todoDirty = true;   // re-persist this state once that save finishes
    renderTodos();
  }
  const added = payload.added || [];
  if (added.length) {
    setStatus(added.length === 1 ? `Scheduled task added: ${added[0]}` : `${added.length} scheduled tasks added`, 'ok', 4000);
  }
});
(async () => {
  display = await window.dashboard.getDisplay(); applyScale();
  launchers = await window.dashboard.listLaunchers();
  todos = await window.dashboard.listTodos();
  syncStatus = await window.dashboard.getSyncStatus().catch(() => null); drawSyncStatus();
  renderLaunchers(); renderTodos();
  $('#tiles .tile')?.focus();   // Enter on start launches the first tile
})();
