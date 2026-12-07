let launchers = [], todos = [], filter = 'open', settingsData, sortDue = false;
let display = { screenWidth: null, screenHeight: null, uiScale: 100 };
const $ = s => document.querySelector(s), status = $('#status'), launching = new Set();
const esc = v => String(v ?? '').replace(/[&<>'"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', "'": '&#39;', '"': '&quot;' }[c]));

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
const tileDetail = x => `${x.system}${x.transaction ? ' / ' + x.transaction : ' / Logon'}`;

function setLaunching(id, on) {
  const tile = document.querySelector(`.tile[data-id="${id}"]`);
  if (!tile) return;
  tile.disabled = on;
  tile.classList.toggle('launching', on);
  tile.setAttribute('aria-busy', on ? 'true' : 'false');
  const detail = tile.querySelector('.tile-detail');
  if (detail) detail.textContent = on ? 'Launching…' : tile.dataset.detail;
}

async function launchTile(x) {
  if (launching.has(x.id)) return;   // ignore a second click/Enter while spawning
  launching.add(x.id);
  setLaunching(x.id, true);
  status.textContent = `Launching ${x.label}…`;
  try {
    const r = await window.dashboard.launch(x.id);
    status.textContent = `Opened ${r.label}`;
  } catch (e) {
    status.textContent = e.message;
  } finally {
    launching.delete(x.id);
    setLaunching(x.id, false);
  }
}

function renderLaunchers() {
  const q = $('#search').value.toLowerCase(), box = $('#tiles');
  box.innerHTML = '';
  launchers.filter(x => (x.label + ' ' + x.system + ' ' + (x.transaction || '')).toLowerCase().includes(q)).forEach(x => {
    const b = document.createElement('button');
    const busy = launching.has(x.id);
    b.type = 'button'; b.className = 'tile' + (busy ? ' launching' : '');
    b.dataset.id = x.id;
    b.dataset.detail = tileDetail(x);
    b.disabled = busy;
    b.setAttribute('aria-busy', busy ? 'true' : 'false');
    b.innerHTML = `<b class="tile-name">${esc(x.label)}</b><span class="tile-detail">${busy ? 'Launching…' : esc(b.dataset.detail)}</span>`;
    b.onclick = () => launchTile(x);
    box.appendChild(b);
  });
}

/* ---------- To-do ---------- */
let editingId = null, dragId = null, todoSaveVersion = 0;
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
  `<div class="datefield"><input ${id ? `id="${id}"` : ''} class="due" value="${esc(value)}" placeholder="dd or dd-mm-yyyy" autocomplete="off" inputmode="numeric" maxlength="10"><button type="button" class="pick" aria-label="Pick date" tabindex="-1">${calIcon}</button><input type="date" class="native" tabindex="-1" aria-hidden="true"></div>`;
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

function focusTodo(id, sel = '.edit') {
  const row = document.querySelector(`#todos .todo[data-id="${id}"]`);
  const el = row && row.querySelector(sel);
  el?.focus?.();
}

function ensureEmptyState() {
  const ul = $('#todos');
  if (ul.querySelector('.todo')) ul.querySelector('.empty')?.remove();
  else if (!ul.querySelector('.empty')) ul.innerHTML = '<li class="empty">No matching tasks.</li>';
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
  li.innerHTML = `${sortDue ? '' : '<span class="grip" title="Drag to reorder" aria-hidden="true">⋮⋮</span>'}<input type="checkbox" ${x.completed ? 'checked' : ''} aria-label="${esc(x.text)}"><div class="body"><span class="text">${esc(x.text)}</span>${x.dueDate ? `<small>${overdue ? 'Overdue · ' : 'Due '}${esc(fmtDue(x.dueDate))}</small>` : ''}</div><div class="row-actions"><button type="button" class="edit">Edit</button></div>`;
  li.querySelector('input').onchange = async e => {
    x.completed = e.target.checked;
    const staysVisible = filter === 'all' || (filter === 'done' ? x.completed : !x.completed);
    if (!staysVisible) {
      await persistTodos();
      removeRow(li);
      return;
    }
    await persistTodos();
    if (sortDue && filter === 'all') {
      renderTodos();
      focusTodo(x.id, 'input[type="checkbox"]');
    } else {
      const updated = todos.find(t => t.id === x.id) || x;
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
    x.text = text; x.dueDate = p.value; editingId = null;   // empty date field removes the due date
    await persistTodos();
    const updated = todos.find(t => t.id === id) || x;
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
      : active.classList.contains('edit-text') ? '.edit-text'
      : active.classList.contains('due') ? '.due'
      : active.classList.contains('pick') ? '.pick'
      : active.classList.contains('edit') ? '.edit'
      : active.classList.contains('delete') ? '.delete'
      : active.classList.contains('save') ? '.save'
      : active.classList.contains('cancel') ? '.cancel' : null)
    : null;

  ul.innerHTML = '';
  const list = visibleTodos();
  if (!list.length) { ul.innerHTML = '<li class="empty">No matching tasks.</li>'; ul.scrollTop = scrollTop; return; }
  list.forEach(x => {
    const li = document.createElement('li');
    li.dataset.id = x.id;
    (x.id === editingId ? editRow : viewRow)(li, x);
    ul.appendChild(li);
  });
  ul.scrollTop = scrollTop;
  if (focusId) {
    const target = document.querySelector(`#todos .todo[data-id="${focusId}"]`);
    const el = focusSel && target ? target.querySelector(focusSel) : null;
    (el || (focusSel ? null : target))?.focus?.({ preventScroll: true });
  }
}

async function persistTodos() {
  const version = ++todoSaveVersion;
  const saved = await window.dashboard.saveTodos(todos);
  // Ignore an older response if a newer save has already started.
  if (version === todoSaveVersion) todos = saved;
  return saved;
}
async function saveTodos() { await persistTodos(); renderTodos(); }

/* ---------- Settings ---------- */
const settingsMsg = t => { $('#settingsStatus').textContent = t || ''; };
const field = (cls, label, inner) => `<label class="f ${cls}"><span>${label}</span>${inner}</label>`;

function drawSettings() {
  $('#sapPath').value = settingsData.sapshcutPath;
  const d = settingsData.display;
  $('#screenW').value = d.screenWidth ?? '';
  $('#screenH').value = d.screenHeight ?? '';
  $('#uiScale').value = d.uiScale ?? 100;
  drawTiles();
  drawCredentials();
}

function credentialOptions(selected) {
  const saved = settingsData.credentials.filter(c => c.saved);
  return `<option value="">— none selected —</option>` +
    saved.map(c => `<option value="${esc(c.id)}" ${c.id === selected ? 'selected' : ''}>${esc(c.savedLabel)}</option>`).join('');
}

function drawTiles() {
  const box = $('#tileEditor'); box.innerHTML = '';
  settingsData.launchers.sort((a, b) => a.order - b.order);
  settingsData.launchers.forEach(x => {
    const row = document.createElement('div');
    row.className = 'row-card grid';
    row.innerHTML =
      field('s4', 'Name', `<input data-k="label" value="${esc(x.label)}" placeholder="Tile name" maxlength="40">`) +
      field('s2', 'System', `<input data-k="system" value="${esc(x.system)}" placeholder="RP1" maxlength="10">`) +
      field('s2', 'Client', `<input data-k="client" value="${esc(x.client)}" placeholder="500" maxlength="3">`) +
      field('s4', 'Transaction', `<input data-k="transaction" value="${esc(x.transaction || '')}" placeholder="Optional T-code">`) +
      field('s5', 'GUI parameters', `<input data-k="guiParm" value="${esc(x.guiParm || '')}" placeholder="/H/10.0.0.1/S/3201">`) +
      field('s4', 'Stored credential', `<select data-k="credentialId">${credentialOptions(x.credentialId)}</select>`) +
      `<div class="actions s3"><label class="check"><input data-k="enabled" type="checkbox" ${x.enabled ? 'checked' : ''}> Enabled</label><button type="button" class="delete">Remove</button></div>`;
    row.querySelectorAll('[data-k]').forEach(el => {
      const k = el.dataset.k;
      const handler = () => {
        if (el.type === 'checkbox') x[k] = el.checked;
        else if (k === 'system' || k === 'transaction') { el.value = el.value.toUpperCase(); x[k] = el.value.trim(); }
        else if (k === 'credentialId') x[k] = el.value || null;
        else x[k] = el.value;
      };
      el.addEventListener(el.tagName === 'SELECT' || el.type === 'checkbox' ? 'change' : 'input', handler);
    });
    row.querySelector('.delete').onclick = () => { settingsData.launchers.splice(settingsData.launchers.indexOf(x), 1); drawTiles(); };
    box.appendChild(row);
  });
  if (!settingsData.launchers.length) box.innerHTML = '<p class="hint">No tiles yet. Use Add tile.</p>';
}

function drawCredentials() {
  const box = $('#credentialEditor'); box.innerHTML = '';
  settingsData.credentials.forEach(c => {
    const row = document.createElement('div');
    row.className = 'row-card grid';
    row.innerHTML =
      field('s3', 'Label', `<input data-k="label" value="${esc(c.label)}" placeholder="e.g. RP1 production" maxlength="40">`) +
      field('s3', 'User ID', `<input data-k="userId" value="${esc(c.userId)}" placeholder="User ID" autocomplete="off">`) +
      field('s3', 'Password', `<input data-k="password" type="password" value="${esc(c.password)}" placeholder="${c.saved ? 'Leave empty to keep current' : 'Password'}" autocomplete="new-password">`) +
      `<div class="actions s3"><button type="button" class="credSave">${c.saved ? 'Update' : 'Save'}</button><button type="button" class="delete credRemove">Remove</button></div>`;
    row.querySelectorAll('[data-k]').forEach(el => el.addEventListener('input', () => { c[el.dataset.k] = el.value; }));
    row.querySelector('.credSave').onclick = async () => {
      try {
        await window.dashboard.saveCredential({ id: c.id, label: c.label, username: c.userId, password: c.password });
        c.saved = true; c.password = ''; c.label = c.label.trim(); c.savedLabel = c.label;
        drawCredentials(); drawTiles();
        settingsMsg(`Stored credential "${c.label}" saved`);
      } catch (e) { settingsMsg(e.message.replace(/^Error invoking remote method '[^']+': (Error: )?/, '')); }
    };
    row.querySelector('.credRemove').onclick = async () => {
      if (c.saved) {
        if (!confirm(`Remove stored credential "${c.savedLabel}"? Tiles using it will have no credential.`)) return;
        await window.dashboard.removeCredential(c.id);
        settingsData.launchers.forEach(x => { if (x.credentialId === c.id) x.credentialId = null; });
      }
      settingsData.credentials = settingsData.credentials.filter(z => z !== c);
      drawCredentials(); drawTiles();
    };
    box.appendChild(row);
  });
  if (!settingsData.credentials.length) box.innerHTML = '<p class="hint">No stored credentials yet. Use Add credential.</p>';
}

const numOrNull = v => (String(v).trim() === '' ? null : Math.round(Number(v)));

$('#openSettings').onclick = async () => {
  const s = await window.dashboard.getSettings();
  settingsData = { ...s, credentials: s.credentials.map(c => ({ ...c, password: '', saved: true, savedLabel: c.label })) };
  settingsMsg('');
  drawSettings();
  $('#settings').showModal();
};
$('#addTile').onclick = () => {
  settingsData.launchers.push({ id: `tile-${crypto.randomUUID().slice(0, 8)}`, label: 'New tile', system: 'RP1', client: '500', guiParm: null, transaction: null, credentialId: null, order: settingsData.launchers.length + 1, enabled: true });
  drawTiles();
};
$('#addCredential').onclick = () => {
  settingsData.credentials.push({ id: `cred-${crypto.randomUUID().slice(0, 8)}`, label: '', userId: '', password: '', saved: false, savedLabel: '' });
  drawCredentials();
};
$('#detectScreen').onclick = () => {
  const dpr = window.devicePixelRatio || 1;
  $('#screenW').value = Math.round(screen.width * dpr);
  $('#screenH').value = Math.round(screen.height * dpr);
};
$('#settingsForm').onsubmit = async e => {
  if (e.submitter?.value === 'cancel') return;
  e.preventDefault();
  settingsData.sapshcutPath = $('#sapPath').value.trim();
  settingsData.display = { screenWidth: numOrNull($('#screenW').value), screenHeight: numOrNull($('#screenH').value), uiScale: numOrNull($('#uiScale').value) ?? 100 };
  settingsData.launchers.forEach((x, i) => { x.order = i + 1; x.label = (x.label || '').trim(); x.guiParm = (x.guiParm || '').trim() || null; x.transaction = (x.transaction || '').trim() || null; });
  try {
    const { credentials, ...config } = settingsData;
    const res = await window.dashboard.saveSettings(config);
    display = res.display; applyScale();
    launchers = await window.dashboard.listLaunchers(); renderLaunchers();
    $('#settings').close();
  } catch (err) { settingsMsg(err.message.replace(/^Error invoking remote method '[^']+': (Error: )?/, '')); }
};

/* ---------- Wiring ---------- */
$('#settings').addEventListener('close', () => $('#tiles .tile')?.focus());
$('#search').oninput = renderLaunchers;
$('#todoDateSlot').outerHTML = dateFieldHTML('todoDate', '');
wireDateField($('#todoForm .datefield'));
$('#todoForm').onsubmit = async e => {
  e.preventDefault();
  const text = $('#todoText').value.trim(); if (!text) return;
  const p = dueOrReport($('#todoDate')); if (!p) return;
  todos.push({ id: crypto.randomUUID(), text, completed: false, dueDate: p.value });
  $('#todoText').value = ''; $('#todoDate').value = '';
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
(async () => {
  display = await window.dashboard.getDisplay(); applyScale();
  launchers = await window.dashboard.listLaunchers();
  todos = await window.dashboard.listTodos();
  renderLaunchers(); renderTodos();
  $('#tiles .tile')?.focus();   // Enter on start launches the first tile
})();
