'use strict';
const $ = (id) => document.getElementById(id);
const state = { view: 'mail', folder: 'inbox', folders: [], search: '', scope: 'folder', offset: 0, list: 0, reader: 0, navigation: 0 };
const invoke = (command, args) => window.__TAURI__.core.invoke(command, args);

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}
function errorMessage(error) {
  return typeof error === 'string' ? error : 'Could not load the local workspace.';
}
function clearReader() {
  const dialog = $('board-reader');
  if (dialog.open) dialog.close();
  if (dialog.contains($('reader'))) document.querySelector('main').append($('reader'));
  activeRead = null;
  state.reader++;
  $('reader').replaceChildren(element('p', 'Select a message to read it here.', 'placeholder'));
  document.body.classList.remove('message-open');
}
const navPaths = {
  admin: 'M3 3h7v8H3zM14 3h7v5h-7zM3 15h7v6H3zM14 12h7v9h-7z',
  assistant: 'M3 8h18v13H3zM3 9l9 7 9-7M16 1v5m-2.5-2.5h5M7 3v3M5.5 4.5h3',
  mail: 'M3 5h18v14H3zM3 6l9 7 9-7',
  calendar: 'M4 6h16v15H4zM8 3v6m8-6v6M4 11h16M8 15h2m4 0h2m-8 3h2',
  contacts: 'M16 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2M14 7a4 4 0 1 1-8 0 4 4 0 0 1 8 0zm6 14v-2a4 4 0 0 0-2-3.5M17 3.3a4 4 0 0 1 0 7.4',
  theme: 'M12 3a9 9 0 1 0 0 18h1a2 2 0 0 0 1.5-3.3 1.5 1.5 0 0 1 1.1-2.5H18a3 3 0 0 0 3-3A9 9 0 0 0 12 3zM7.5 11h.01M10 7.5h.01m4 0h.01m3 3h.01',
  inbox: 'M3 14l3-8h12l3 8v6H3zM3 14h5l2 3h4l2-3h5',
  starred: 'm12 3 2.8 5.7 6.2.9-4.5 4.4 1.1 6.2-5.6-3-5.6 3 1.1-6.2L3 9.6l6.2-.9z',
  sent: 'm21 3-6 18-4-8-8-4zM11 13 21 3',
  drafts: 'M5 3h9l5 5v13H5zM14 3v6h5M8 13h8m-8 4h6',
  archive: 'M4 4h16v5H4zM6 9v12h12V9m-8 4h4',
  trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13m-8 4v5m4-5v5',
  folder: 'M3 7V5h7l3 3h8v12H3zM3 10h18',
  account: 'M2 5h15v12H2zM2 6l7.5 6L17 6m5 9a3 3 0 1 0-6 0 3 3 0 0 0 6 0zm-7 7c0-3 2-4 4-4s4 1 4 4',
  local: 'M3 7V5h7l3 3h8v12H3zM3 10h18m-13 5h8',
  junk: 'M12 22c-5 0-8-3-8-7 0-3 2-5 4-7 0 3 1 3 1 3 2-2 3-5 3-9 4 3 6 7 6 10l2-2c1 2 1 3 1 5 0 4-4 7-9 7z',
  outbox: 'M3 14l3-8h12l3 8v6H3zM3 14h5l2 3h4l2-3h5M12 13V2m-3 3 3-3 3 3',
};
function lineIcon(d, className) {
  const ns = 'http://www.w3.org/2000/svg';
  const icon = document.createElementNS(ns, 'svg');
  const path = document.createElementNS(ns, 'path');
  icon.setAttribute('viewBox', '0 0 24 24');
  icon.setAttribute('aria-hidden', 'true');
  icon.setAttribute('focusable', 'false');
  icon.classList.add(...className.split(' '));
  path.setAttribute('d', d);
  icon.append(path);
  return icon;
}
function decorateNavigation(row, label, key) {
  const icon = lineIcon(Object.hasOwn(navPaths, key) ? navPaths[key] : navPaths.folder, 'nav-icon');
  row.classList.add('nav-item');
  row.setAttribute('aria-label', label);
  row.title = label;
  row.replaceChildren(icon, element('span', label, 'nav-label'));
}
const closedNavigation = new Set();
const folderRows = new Map();
let disclosureId = 0;
function disclosure(key, label, target, button = element('button'), onChange = () => {}) {
  button.classList.add('navigation-disclosure');
  button.type = 'button';
  if (!target.id) target.id = `navigation-group-${++disclosureId}`;
  button.setAttribute('aria-controls', target.id);
  button.prepend(lineIcon('m9 5 7 7-7 7', 'nav-icon disclosure-icon'));
  function setOpen(open) {
    if (open) closedNavigation.delete(key);
    else closedNavigation.add(key);
    target.hidden = !open;
    button.setAttribute('aria-expanded', String(open));
    button.setAttribute('aria-label', `${open ? 'Collapse' : 'Expand'} ${label}`);
    button.title = button.getAttribute('aria-label');
    onChange(open);
  }
  setOpen(!closedNavigation.has(key));
  button.onclick = () => setOpen(target.hidden);
  return { button, open: () => setOpen(true) };
}
function sectionHeading(key, label, target, icon) {
  const heading = element('h2', null, 'section-heading');
  const caption = element('span', label, 'section-label');
  caption.title = `Double-click to expand or collapse ${label}`;
  const control = disclosure(key, label, target);
  if (icon) {
    heading.classList.add('folder-section');
    heading.append(control.button, lineIcon(navPaths[icon], `nav-icon folder-glyph glyph-${icon}`), caption);
  } else heading.append(caption, control.button);
  heading.ondblclick = (event) => {
    if (!control.button.contains(event.target)) control.button.click();
  };
  return { heading, open: control.open };
}
function markFolder(reveal = false) {
  for (const { key, button, parents } of folderRows.values()) {
    const current = state.view === 'mail' && key === state.folder;
    button.setAttribute('aria-current', String(current));
    if (current && reveal) parents.forEach((open) => open());
  }
}
const folderRanks = ['inbox', 'drafts', 'sent', 'junk', 'trash', 'archive', 'outbox'];
const folderCollator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
let folderBadgeId = 0;
const unreadCount = (folder) => Number.isSafeInteger(folder?.unread) && folder.unread > 0 ? folder.unread : 0;
function folders() {
  folderRows.clear();
  renderFolderTree(false);
  renderFolderTree(true);
  markFolder();
}
function renderFolderTree(unreadOnly) {
  const groups = new Map();
  const byKey = new Map(state.folders.map((folder) => [folder.key, folder]));
  const splitPath = (label) => label.split('/').map((segment) => segment.trim()).filter(Boolean);
  function localPath(folder) {
    const chain = [folder];
    const seen = new Set([folder.key]);
    while (chain.length < 32) {
      const parent = byKey.get(chain.at(-1).parent);
      if (!parent?.key.startsWith('local-') || seen.has(parent.key)) break;
      seen.add(parent.key);
      chain.push(parent);
    }
    return chain.reverse().flatMap(({ label }) => splitPath(label));
  }
  for (const folder of state.folders) {
    const kind = folder.key.startsWith('local-') ? 'local' : folder.account ? 'account' : 'built-in';
    if (unreadOnly && (kind === 'built-in' || !unreadCount(folder))) continue;
    const groupKey = JSON.stringify([unreadOnly, kind, folder.account]);
    if (!groups.has(groupKey)) groups.set(groupKey, { kind, label: folder.account || 'Mail folders', nodes: new Map() });
    const group = groups.get(groupKey);
    let branch = group;
    const parts = kind === 'built-in' ? [folder.label] : kind === 'local' ? localPath(folder) : splitPath(folder.label);
    if (!parts.length) parts.push(folder.label);
    for (const part of parts) {
      if (!branch.nodes.has(part)) branch.nodes.set(part, { folders: [], nodes: new Map(), descendantsUnread: 0 });
      if (branch !== group) branch.descendantsUnread += unreadCount(folder);
      branch = branch.nodes.get(part);
    }
    // Only real records can be selected; missing ancestors are disclosure-only.
    branch.folders.push(folder);
  }
  const contents = document.createDocumentFragment();
  const body = element('div', null, 'folder-children');
  if (unreadOnly) {
    contents.append(sectionHeading('unread-root', 'Unread Folders', body).heading, body);
    if (!groups.size) body.append(element('p', 'No unread folders', 'folder-tree-empty'));
  } else contents.append(element('h2', 'All Folders', 'folder-tree-title'));
  const container = unreadOnly ? body : contents;
  const rank = (branch) => {
    const index = folderRanks.indexOf(branch.folders[0]?.role);
    return index < 0 ? folderRanks.length : index;
  };
  function renderBranches(target, nodes, path, parents, depth, keepOrder = false) {
    const ordered = [...nodes];
    if (!keepOrder) ordered.sort(([a, left], [b, right]) => (depth === 0 ? rank(left) - rank(right) : 0) || folderCollator.compare(a, b));
    for (const [part, branch] of ordered) {
      const branchPath = [...path, part];
      const fullPath = branchPath.slice(1).join('/');
      const label = part || '/';
      const children = branch.nodes.size ? element('div', null, 'folder-children') : null;
      let control;
      const rows = branch.folders.length ? branch.folders : [null];
      for (const [index, folder] of rows.entries()) {
        const entry = element('div', null, 'folder-entry');
        entry.dataset.depth = String(Math.min(depth, 4));
        const row = element('button', null, 'folder');
        row.type = 'button';
        const role = folder?.role ?? folder?.key;
        const glyph = Object.hasOwn(navPaths, role) ? role : 'folder';
        decorateNavigation(row, label, glyph);
        row.querySelector('svg').classList.add('folder-glyph', `glyph-${glyph}`);
        const badge = element('span', null, 'folder-count');
        badge.id = `folder-unread-${++folderBadgeId}`;
        row.append(badge);
        const ownUnread = unreadCount(folder);
        const updateBadge = (open) => {
          const descendants = open || index !== 0 ? 0 : branch.descendantsUnread;
          const count = ownUnread + descendants;
          const detail = count ? `${count} unread${descendants ? ' including subfolders' : ''}` : '';
          if (folder) row.title = `${folder.account ? `${folder.account}: ${folder.label}` : fullPath}${detail ? ` - ${detail}` : ''}`;
          badge.textContent = String(count);
          badge.hidden = !count;
          badge.setAttribute('aria-label', detail);
          badge.classList.toggle('folder-count-rollup', descendants > 0);
          row.classList.toggle('folder-has-unread', ownUnread > 0);
          if (count) row.setAttribute('aria-describedby', badge.id);
          else row.removeAttribute('aria-describedby');
        };
        updateBadge(true);
        if (folder) {
          row.onclick = () => select('mail', folder.key);
          folderRows.set(row, { key: folder.key, button: row, parents });
          if (mailMenus?.isFavorite(folder.key)) row.classList.add('favorite-folder');
          mailMenus?.bindFolder(row, folder, () => folderActions(folder));
        } else row.classList.add('virtual-folder');
        entry.append(row);
        if (index === 0 && children) {
          control = disclosure(JSON.stringify(branchPath), `${fullPath || '/'} subfolders`, children, folder ? undefined : row, updateBadge);
          if (folder) entry.prepend(control.button);
        } else if (folder) entry.prepend(element('span', null, 'folder-toggle-spacer'));
        target.append(entry);
      }
      if (children) {
        renderBranches(children, branch.nodes, branchPath, [...parents, control.open], depth + 1);
        target.append(children);
      }
    }
  }
  const groupRank = { account: 0, local: 1, 'built-in': 2 };
  for (const [key, group] of [...groups].sort(([, a], [, b]) => groupRank[a.kind] - groupRank[b.kind])) {
    const children = element('div', null, 'folder-children');
    children.setAttribute('role', 'group');
    children.setAttribute('aria-label', group.label);
    const header = sectionHeading(key, group.label, children, group.kind === 'account' ? 'account' : group.kind === 'local' ? 'local' : 'folder');
    renderBranches(children, group.nodes, [key], [header.open], 0, group.kind === 'built-in');
    container.append(header.heading, children);
  }
  $(unreadOnly ? 'unread-folders' : 'folders').replaceChildren(contents);
}
function select(view, folder, options = {}) {
  if (state.view === 'theme' && view !== 'theme') window.InkwellTheme.revert();
  state.view = view;
  $('mail-filters').hidden = !['mail', 'search'].includes(view);
  if (folder) state.folder = folder;
  state.offset = 0;
  state.search = options.query || '';
  state.scope = options.scope || 'folder';
  state.date = options.date;
  state.person = options.person;
  $('search').value = state.search;
  $('search-scope').value = options.scope || 'workspace';
  markFolder(Boolean(folder));
  const target = view === 'mail' && remoteFolderId(state.folder);
  syncButton.title = target ? 'Sync this Outlook folder' : 'Sync Outlook folders';
  syncButton.setAttribute('aria-label', syncButton.title);
  for (const button of $('sections').querySelectorAll('button')) {
    button.setAttribute('aria-pressed', String(button.dataset.view === (view === 'assistant' ? 'admin' : view)));
  }
  clearReader();
  document.body.dataset.view = view;
  void load();
}
async function refresh() {
  const ticket = ++state.navigation;
  const list = state.list;
  try {
    const result = await invoke('folders');
    if (ticket !== state.navigation) return;
    state.folders = result;
    folders();
    if (!result.some((folder) => folder.key === state.folder)) {
      select(state.view, 'inbox');
      return;
    }
    if (list === state.list) await load();
  } catch (error) {
    if (ticket === state.navigation && list === state.list) $('status').textContent = errorMessage(error);
  }
}
const messageRows = new WeakMap();
let activeRead = null;
let readQueue = Promise.resolve();
function markPreviousRead(id) {
  const previous = activeRead;
  if (!previous || previous.id === id) return;
  activeRead = null;
  if (!previous.unread || (!previous.outlook_account && !previous.local) || pendingOutlook.has(String(previous.id))) return;
  const key = String(previous.id);
  pendingOutlook.add(key);
  readQueue = readQueue.then(async () => {
    reportOperation('Marking previous message as read...');
    const operation = { action: 'set_read', ids: [previous.id], read: true };
    try {
      if (previous.outlook_account) {
        const report = await invoke('apply_outlook_mail', { action: operation });
        if (report.items?.[0]?.status !== 'synchronized') throw report.items?.[0]?.message || 'Outlook did not confirm the read status.';
      } else await invoke('apply_local_mail', { action: operation });
      previous.unread = false;
      for (const row of $('rows').querySelectorAll(`[data-message-id="${key}"]`)) {
        row.classList.remove('unread');
        const data = messageRows.get(row);
        if (data) data.unread = false;
        // Leave displayed rows in place so an update cannot shift the reader or keyboard focus.
      }
      reportOperation('Previous message marked as read.');
      await refreshFolderBadges();
    } catch (error) { reportOperation(error?.message || String(error)); }
    finally { pendingOutlook.delete(key); if (selectedMail.size) paintSelection(); }
  });
}
const selectedMail = new Set();
let selectionAnchor = null;
let bulkBusy = false;
function resetSelection() {
  selectionAnchor = null;
  selectedMail.clear();
  paintSelection();
}
function selectionRoot(row) {
  return row.closest('.mail-thread')?.querySelector('.mail-row') || row;
}
function selectedItems() {
  const items = new Map();
  for (const row of selectedMail) {
    const head = messageRows.get(row);
    for (const item of head.members || [head]) items.set(item.id, item);
  }
  return [...items.values()];
}
function selectionCount() {
  return [...selectedMail].reduce((sum, row) => sum + (messageRows.get(row).thread_count || 1), 0);
}
function bulkCommands() {
  const items = selectedItems();
  if (selectionCount() !== items.length || items.length > 500) return [];
  const outlook = items.every(item => item.outlook_account);
  const local = items.every(item => item.local && !item.outlook_account);
  const trash = items.every(item => item.in_trash);
  const outsideTrash = items.every(item => !item.in_trash);
  const blocked = !outlook && !local ? 'Select Outlook or local messages separately.'
    : items.length > 500 ? 'Select at most 500 messages.'
    : bulkBusy || items.some(item => pendingOutlook.has(String(item.id))) ? 'Waiting for pending changes.' : '';
  const commands = [];
  function add(label, action, fields = {}, reason = '') {
    const ids = items.map(item => item.id);
    commands.push({ label, run: blocked || reason || (() => applyBulk({ action, ids, ...fields }, outlook)) });
  }
  add('Archive', outlook ? 'archive' : 'move', outlook ? {} : { folder: 'archive' }, local && !outsideTrash ? 'Restore local mail before archiving.' : '');
  const junk = items.every(item => item.in_junk);
  add(junk ? 'Mark as not junk' : 'Mark as junk', junk ? 'not_junk' : 'junk', {}, !outlook ? 'Junk requires an Outlook mailbox.' : !junk && items.some(item => item.in_junk) ? 'Select junk and non-junk messages separately.' : '');
  add('Mark as read', 'set_read', { read: true });
  add('Mark as unread', 'set_read', { read: false });
  add(items.every(item => item.flagged) ? 'Clear flags' : 'Flag', 'set_flagged', { flagged: !items.every(item => item.flagged) });
  if (trash && local) add('Restore', 'restore');
  else if (trash) add('Delete permanently', 'permanently_delete', { confirmed: true });
  else add('Delete', outlook ? 'trash' : 'move', outlook ? {} : { folder: 'trash' }, outsideTrash ? '' : 'Select Trash messages separately.');
  commands.push({ label: 'Unsubscribe', run: () => window.InkwellAssistant.start(items.map(item => item.id)) });
  return commands;
}
function paintSelection() {
  const bar = $('bulk-actions');
  for (const row of $('rows').querySelectorAll('.mail-row')) row.setAttribute('aria-pressed', String(selectedMail.has(selectionRoot(row))));
  bar.hidden = !selectedMail.size;
  bar.replaceChildren();
  if (bar.hidden) return;
  const count = selectionCount();
  bar.append(element('strong', `${count} selected`));
  const items = selectedItems();
  const sources = new Set(items.map(item => item.outlook_account ? 'Outlook' : item.local ? 'local' : 'unsupported'));
  if (count > 500) bar.append(element('span', 'Select up to 500 messages or switch to individual view.'));
  else if (items.length !== count) {
    const error = [...selectedMail].some(row => messageRows.get(row).threadError);
    bar.append(element('span', error ? 'Could not load the whole thread. Refresh before acting.' : 'Loading thread members...'));
    if (!error && [...selectedMail].some(row => {
      const item = messageRows.get(row);
      return item.threadArgs && !item.members && !item.threadLoading;
    })) void resolveSelection();
  } else if (sources.size > 1 || sources.has('unsupported')) bar.append(element('span', 'Select only Outlook mail or only local mail.'));
  for (const { label, run } of bulkCommands()) {
    const control = action(label, typeof run === 'function' ? run : null);
    control.disabled = typeof run !== 'function';
    control.title = control.disabled ? run : `${label} (${count})`;
    bar.append(control);
  }
  bar.append(action('Clear selection', resetSelection));
}
async function resolveSelection() {
  const ticket = state.list;
  for (const row of [...selectedMail]) {
    if (ticket !== state.list || !selectedMail.has(row)) continue;
    const data = messageRows.get(row);
    if (!data.threadArgs || data.members || data.threadLoading) continue;
    data.threadLoading = true;
    try {
      const members = new Map();
      let offset = 0;
      do {
        const page = await invoke('messages', { ...data.threadArgs, offset });
        if (ticket !== state.list) return;
        for (const item of page.rows) members.set(item.id, item);
        offset += page.rows.length;
        if (!page.more || !page.rows.length || offset >= data.thread_count) break;
      } while (selectedMail.has(row));
      if (!selectedMail.has(row)) continue;
      if (members.size !== data.thread_count || !members.has(data.id)) throw Error('Thread changed');
      data.members = [...members.values()];
    } catch { data.threadError = true; }
    finally { data.threadLoading = false; }
  }
  if (ticket === state.list && selectedMail.size) paintSelection();
}
function selectMail(event, row) {
  const toggle = event.ctrlKey || event.metaKey;
  if (!toggle && !event.shiftKey) return openMessage(messageRows.get(row).id, row);
  row = selectionRoot(row);
  if (event.shiftKey) {
    const rows = [...$('rows').querySelectorAll('.mail-row')].filter(item => !item.closest('[hidden]'));
    const start = rows.includes(selectionAnchor) ? selectionAnchor : row;
    const a = rows.indexOf(start), b = rows.indexOf(row);
    if (!toggle) selectedMail.clear();
    for (const item of rows.slice(Math.min(a, b), Math.max(a, b) + 1)) selectedMail.add(selectionRoot(item));
    selectionAnchor = start;
  } else {
    if (!selectedMail.size && selectionAnchor?.isConnected) selectedMail.add(selectionAnchor);
    if (selectedMail.has(row)) selectedMail.delete(row); else selectedMail.add(row);
    selectionAnchor = selectedMail.size ? row : null;
  }
  paintSelection();
}
const deletions = new Map();
let deleteTimer;
async function runMailChange(operation, outlook) {
  const command = outlook ? 'apply_outlook_mail' : 'apply_local_mail';
  if (!['trash', 'permanently_delete'].includes(operation.action) && operation.folder !== 'trash') return invoke(command, { action: operation });
  const meter = $('delete-meter'), bar = meter.querySelector('progress'), label = meter.querySelector('span');
  const job = { total: operation.ids.length, processed: 0, confirmed: 0 };
  function paint() {
    const jobs = [...deletions.keys()];
    const sum = key => jobs.reduce((n, item) => n + item[key], 0);
    bar.max = sum('total'); bar.value = sum('processed');
    label.textContent = `Deleting: ${bar.value}/${bar.max} processed · ${sum('confirmed')} confirmed`;
    meter.hidden = false;
  }
  clearTimeout(deleteTimer);
  deletions.set(job, true);
  paint();
  const progress = new window.__TAURI__.core.Channel();
  progress.onmessage = ([processed, confirmed]) => {
    if (!deletions.has(job)) return;
    Object.assign(job, { processed, confirmed }); paint();
  };
  try {
    const result = await invoke(command, { action: operation, progress });
    job.processed = job.total;
    job.confirmed = outlook ? result.items.filter(item => item.status === 'synchronized').length : result.changed;
    paint();
    return result;
  } finally {
    deletions.delete(job);
    if (deletions.size) paint();
    else deleteTimer = setTimeout(() => { meter.hidden = true; }, 2200);
  }
}
async function applyBulk(operation, outlook) {
  if (bulkBusy) return;
  const { ids } = operation;
  const current = new Set(selectedItems().map(item => item.id));
  if (ids.length !== current.size || ids.some(id => !current.has(id) || pendingOutlook.has(String(id)))) return;
  if (operation.action === 'permanently_delete' && !window.confirm(`Permanently delete ${ids.length} messages from Outlook? This cannot be undone.`)) return;
  if ((operation.action === 'trash' || operation.folder === 'trash') && !window.confirm(`Move ${ids.length} messages to Trash?`)) return;
  const ticket = state.list;
  bulkBusy = true;
  ids.forEach(id => pendingOutlook.add(String(id)));
  paintSelection();
  reportOperation(`Updating ${ids.length} messages...`);
  try {
    const result = await runMailChange(operation, outlook);
    const reports = new Map((result.items || []).map(item => [item.id, item]));
    const failed = outlook ? ids.filter(id => reports.get(id)?.status !== 'synchronized') : [];
    const count = ids.length - failed.length;
    const problem = failed.length ? ` ${failed.length} not confirmed or pending. ${reports.get(failed[0])?.message || 'Check Outlook before retrying.'}` : '';
    reportOperation(`${count} of ${ids.length} messages ${outlook ? 'synchronized' : 'updated'}.${problem}`);
    if (count && ticket === state.list) {
      if (activeRead && ids.includes(activeRead.id)) clearReader();
      await refresh();
    } else if (count) await refreshFolderBadges();
  } catch (error) { reportOperation(error?.message || String(error)); }
  finally {
    ids.forEach(id => pendingOutlook.delete(String(id)));
    bulkBusy = false;
    if (selectedMail.size) paintSelection();
  }
}
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && selectedMail.size && !document.querySelector('dialog[open], .mail-context-menu')) resetSelection();
});
function showSubscription(row, data) {
  const email = senderIdentity(data.sender).email;
  const confirmed = email && window.InkwellAssistant?.unsubscribedAt(email);
  if (typeof confirmed !== 'number') return;
  const date = row.querySelector('.date');
  const pill = row.querySelector('.unsubscribe-pill') || element('span', 'Unsubscribed', 'unsubscribe-pill');
  const later = confirmed > 0 && Date.parse(data.date) > confirmed * 1000;
  pill.classList.toggle('received-later', later);
  pill.title = (confirmed ? `Unsubscribed on ${new Date(confirmed * 1000).toLocaleString()}.` : 'Unsubscription confirmed.') +
    (later ? ' This message arrived after confirmation.' : '');
  pill.setAttribute('aria-label', pill.title);
  date.prepend(pill);
}
window.addEventListener('inkwell-unsubscribed', () => {
  for (const row of $('rows').querySelectorAll('.mail-row')) showSubscription(row, messageRows.get(row));
});
function mailRow(data, changeCategory = null) {
  const row = element('button', null, 'mail-row');
  row.type = 'button';
  if (data.unread) row.classList.add('unread');
  const sender = senderLabel(data.sender, 'sender');
  const date = element('time', formatDate(data.date), 'date');
  const subject = element('span', data.subject || '(No subject)', 'subject');

  row.append(sender, date, subject);
  showSubscription(row, data);
  row.dataset.messageId = String(data.id);
  messageRows.set(row, data);
  row.onclick = event => selectMail(event, row);
  row.setAttribute('aria-pressed', 'false');
  mailMenus?.bindMessage(row, data, () => {
    const actions = messageActions(data, row);
    if (typeof changeCategory === 'function') actions.changeCategory = changeCategory;
    const root = selectionRoot(row);
    if (!selectedMail.has(root) || (selectedMail.size === 1 && root.closest('.mail-thread'))) return actions;
    return { bulk: [...bulkCommands(), { label: 'Create rule', run: actions.createRule }], changeCategory: actions.changeCategory };
  });
  const card = element('div', null, 'mail-card');
  const actions = element('div', null, 'mail-row-actions');
  actions.setAttribute('role', 'group');
  actions.setAttribute('aria-label', 'Message quick actions');
  const supported = data.local || Boolean(data.outlook_account);
  function quick(label, glyph, onClick, pressed) {
    const control = readerAction(label, glyph, onClick);
    control.disabled = !supported;
    if (!supported) control.title += ' (mailbox does not support changes here)';
    if (pressed != null) control.setAttribute('aria-pressed', String(Boolean(pressed)));
    actions.append(control);
  }
  quick(data.in_junk ? 'Mark as not junk' : 'Mark as junk', 'junk', () => messageActions(data, row).junk?.(), Boolean(data.in_junk));
  if (!data.outlook_account) {
    actions.lastElementChild.disabled = true;
    actions.lastElementChild.title = 'Mark as junk requires an Outlook mailbox';
  }
  quick(data.pinned ? 'Unpin email' : 'Pin email', 'pin', () => messageActions(data, row).pin?.(), Boolean(data.pinned));
  quick(data.flagged ? 'Clear flag' : 'Flag email', 'flag', () => messageActions(data, row).flag?.(), Boolean(data.flagged));
  const attachment = element('span', null, 'mail-attachment');
  attachment.dataset.present = String(data.has_attachments === true);
  attachment.title = data.has_attachments === true ? 'Has attachments' : data.has_attachments === false ? 'No attachments' : 'Attachment status unknown';
  attachment.setAttribute('role', 'img');
  attachment.setAttribute('aria-label', attachment.title);
  attachment.append(lineIcon(readerIcons.paperclip, 'action-icon'));
  actions.append(attachment);
  quick(data.starred ? 'Remove favorite' : 'Favorite email', 'star', () => messageActions(data, row).star?.(), Boolean(data.starred));
  quick('Archive email', 'archive', () => messageActions(data, row).archive?.());
  card.append(row, actions);
  return card;
}
function item(title, detail) {
  const row = element('article', null, 'record');
  row.append(element('strong', title), element('p', detail));
  return row;
}
function formatDate(value) {
  if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return value;
  const date = new Date(value);
  if (Number.isNaN(+date)) return value;
  if (date.toDateString() === new Date().toDateString()) return `Today, ${date.toLocaleTimeString([], { timeStyle: 'short' })}`;
  return date.toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
}
const groupModes = ['none', 'sender-asc', 'sender-desc', 'timeline'];
const groupLabels = ['None', 'Sender A–Z', 'Sender Z–A', 'Timeline'];
let grouping = 'none';
try {
  const saved = localStorage.getItem('inkwell.grouping');
  if (groupModes.includes(saved)) grouping = saved;
} catch {}
function showGrouping() {
  const index = groupModes.indexOf(grouping);
  const button = $('group-by');
  button.title = `Group by: ${groupLabels[index]} · Next: ${groupLabels[(index + 1) % groupModes.length]}`;
  button.setAttribute('aria-label', `Group by: ${groupLabels[index]}`);
  button.setAttribute('aria-pressed', String(index !== 0));
  button.replaceChildren(lineIcon('M3 4h5v5H3zM3 15h5v5H3zM12 6h9M12 17h9', 'action-icon'));
  if (index) button.append(element('span', groupLabels[index]));
}
$('group-by').onclick = () => {
  grouping = groupModes[(groupModes.indexOf(grouping) + 1) % groupModes.length];
  try { localStorage.setItem('inkwell.grouping', grouping); } catch {}
  showGrouping();
  void load();
};
showGrouping();
function timelineLabel(value, now) {
  const date = new Date(/^\d{4}-\d{2}-\d{2}$/.test(value) ? `${value}T00:00:00` : value);
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  if (date >= today) return 'Today';
  const week = new Date(today);
  week.setDate(today.getDate() - today.getDay());
  if (date >= week) return 'This week';
  if (date >= new Date(now.getFullYear(), now.getMonth(), 1)) return 'This month';
  if (date >= new Date(now.getFullYear(), now.getMonth() - 1, 1)) return 'Last month';
  return 'Older';
}
function groupedRows(items, args, cursor) {
  const rows = [];
  for (const item of items) {
    if (args.filters.grouping !== 'none') {
      const timeline = args.filters.grouping === 'timeline';
      const label = timeline ? timelineLabel(item.date, cursor.now) : item.sender.trim() || 'Unknown sender';
      const key = label.normalize('NFKC').toLowerCase();
      if (key !== cursor.last) {
        const section = element('details', null, 'mail-group');
        section.open = true;
        const headings = ['Today', 'This week', 'This month', 'Last month', 'Older'];
        const hue = timeline ? [166, 212, 35, 332, 262][headings.indexOf(label)] : [...key].reduce((h, c) => (h * 31 + c.codePointAt(0)) % 360, 0);
        section.style.setProperty('--category', `hsl(${hue} 60% 46%)`);
        const body = element('div', null, 'mail-group-body');
        section.append(element('summary', label, 'mail-group-heading'), body);
        section.ontoggle = () => {
          body.hidden = !section.open;
          if (!section.open && [...selectedMail].some(row => body.contains(row))) resetSelection();
        };
        cursor.body = body;
        rows.push(section);
        cursor.last = key;
      }
    }
    const card = listRow(item, args);
    if (cursor.body) cursor.body.append(card);
    else rows.push(card);
  }
  return rows;
}
let threaded = false;
try { threaded = localStorage.getItem('inkwell.threaded') === 'true'; } catch {}
for (const [id, enabled, path] of [
  ['individual-view', false, 'M4 5h16M4 12h16M4 19h16'],
  ['thread-view', true, 'M3 4h18v5H3zM6 9v10h4m-4-5h4m3 0h8m-8 5h8'],
]) {
  const button = $(id);
  button.append(lineIcon(path, 'action-icon'));
  button.onclick = () => {
    if (threaded === enabled) return;
    threaded = enabled;
    try { localStorage.setItem('inkwell.threaded', String(threaded)); } catch {}
    clearReader();
    void load();
  };
}
function listRow(data, args) {
  const head = mailRow(data);
  if (!threaded || !data.thread || data.thread_count < 2) return head;
  data.threadArgs = { ...args, filters: { ...args.filters, threaded: false, thread: data.thread } };
  const group = element('section', null, 'mail-thread');
  const children = element('div', null, 'thread-children');
  children.hidden = true;
  let offset = 0, loading = false;
  const more = action('Show more replies', fetchReplies);
  async function fetchReplies() {
    if (loading) return;
    loading = true;
    more.disabled = true;
    more.textContent = 'Loading replies...';
    children.append(more);
    try {
      const page = await invoke('messages', { ...args, offset, filters: { ...args.filters, threaded: false, thread: data.thread } });
      if (!group.isConnected) return;
      offset += page.rows.length;
      more.before(...page.rows.filter(item => item.id !== data.id).map(mailRow));
      if (selectedMail.size) paintSelection();
      if (page.more && page.rows.length) more.textContent = 'Show more replies';
      else more.remove();
    } catch (error) { more.textContent = 'Retry loading replies'; reportOperation(errorMessage(error)); }
    finally { loading = false; more.disabled = false; }
  }
  const toggle = action(`${data.thread_count} messages${data.thread_unread ? ` · ${data.thread_unread} unread` : ''}`, () => {
    children.hidden = !children.hidden;
    toggle.setAttribute('aria-expanded', String(!children.hidden));
    if (!children.hidden && !offset) void fetchReplies();
    if (children.hidden && [...selectedMail].some(row => children.contains(row))) resetSelection();
  });
  toggle.className = 'thread-toggle';
  toggle.setAttribute('aria-label', toggle.textContent);
  toggle.setAttribute('aria-expanded', 'false');
  group.append(head, toggle, children);
  return group;
}
async function load() {
  $('mail-view').hidden = !['mail', 'search'].includes(state.view);
  $('individual-view').setAttribute('aria-pressed', String(!threaded));
  $('thread-view').setAttribute('aria-pressed', String(threaded));
  resetSelection();
  const ticket = ++state.list;
  nextPage = null;
  mailObserver.unobserve($('mail-tail'));
  $('mail-tail').hidden = true;
  $('retry-mail-page').hidden = true;
  $('mail-tail-status').textContent = '';
  const { view, folder, search, scope } = state;
  const offset = 0;
  $('overview-tabs').hidden = !['admin','assistant'].includes(view);
  $('dashboard-tab').setAttribute('aria-pressed', String(view === 'admin'));
  $('assistant-tab').setAttribute('aria-pressed', String(view === 'assistant'));
  home.hidden = view !== 'assistant' && !(view === 'mail' && (folder === 'inbox' || state.folders.some(f => f.key === folder && f.role === 'inbox')));
  updateHome();
  $('assistant-page').hidden = view !== 'assistant';
  $('mail-tabs').hidden = ['assistant', 'admin'].includes(view) || !mailTabs.size;
  window.InkwellAdmin?.leave();
  if (view === 'admin') {
    window.InkwellAssistant.leave();
    $('title').textContent = 'Overview';
    $('status').textContent = '';
    $('rows').replaceChildren();
    $('index').scrollTop = 0;
    window.InkwellAdmin.mount($('rows'));
    return;
  }
  if (view === 'assistant') {
    $('title').textContent = 'Inkwell Assistant';
    $('status').textContent = '';
    $('rows').replaceChildren();
    $('index').scrollTop = 0;
    window.InkwellAssistant.mount(mailRow);
    return;
  }
  window.InkwellAssistant?.leave();
  if (view === 'theme') {
    $('title').textContent = 'Theme Studio';
    $('status').textContent = '';
    $('rows').replaceChildren();
    window.InkwellTheme.mount($('rows'));
    return;
  }
  if (view === 'calendar') {
    $('title').textContent = 'Calendar';
    $('status').textContent = '';
    $('rows').replaceChildren();
    window.InkwellCalendar.mount($('rows'), state.date);
    return;
  }
  const isMail = ['mail', 'search'].includes(view);
  $('title').textContent = view === 'search' ? 'Workspace search' : view === 'mail' ? state.folders.find((item) => item.key === folder)?.label || 'Inbox' : 'People';
  $('status').textContent = 'Reading workspace...';
  $('rows').replaceChildren();
  $('index').scrollTop = 0;
  try {
    const controls = $('mail-filters').elements;
    const filters = { unread: controls.unread.checked, starred: controls.starred.checked, from: controls.from.value || null, to: controls.to.value || null, oldest: controls.order.value === 'oldest' };
    filters.threaded = threaded;
    filters.grouping = grouping;
    const [result, hits] = await Promise.all([
      isMail ? invoke('messages', { folder, search, offset, scope: view === 'search' ? 'all' : scope, filters }) : invoke('contacts'),
      view === 'search' && !offset ? invoke('workspace_results', { query: search }) : null,
    ]);
    if (ticket !== state.list) return;
    if (view === 'contacts') {
      renderPeople(result);
      if (state.person) {
        const person = result.find((item) => String(item.id) === state.person);
        state.person = null;
        if (person) openContact(person);
      }
      return;
    }
    const args = { folder, search, scope: view === 'search' ? 'all' : scope, filters };
    const cursor = { now: new Date(), last: null };
    const rows = groupedRows(result.rows, args, cursor);
    const groups = [];
    if (hits) {
      const addGroup = (label, items, activate) => {
        if (!items.length) return;
        const group = element('section', null, 'search-group');
        group.append(element('h2', label));
        for (const hit of items) {
          const row = action('', () => activate(hit)); row.className = 'search-hit';
          row.append(element('strong', hit.title), element('span', hit.detail, 'metadata')); group.append(row);
        }
        groups.push(group);
      };
      addGroup('People', hits.contacts, (hit) => select('contacts', null, { person: hit.target }));
      addGroup('Calendar', hits.events, (hit) => select('calendar', null, { date: hit.target }));
      addGroup('Folders', hits.folders, (hit) => select('mail', hit.target));
    }
    if (view === 'search' && rows.length) groups.push(element('h2', 'Mail'));
    $('rows').replaceChildren(...groups, ...rows);
    $('status').textContent = rows.length || groups.length ? '' : 'Nothing to show here.';
    if (!rows.length && view === 'mail' && !search && !filters.unread && !filters.starred && !filters.from && !filters.to && remoteFolderId(folder)) {
      $('status').textContent = 'No messages are cached in this Outlook folder yet.';
    }
    if (isMail && result.more && result.rows.length) {
      nextPage = { ticket, offset: result.rows.length, args, cursor };
      $('mail-tail').hidden = false;
      mailObserver.observe($('mail-tail'));
    }
  } catch (error) {
    if (ticket === state.list) $('status').textContent = errorMessage(error);
  }
}
function senderIdentity(value) {
  const source = String(value || '').trim();
  const named = /^(.*?)\s*<([^<>\s]+)>$/.exec(source);
  const email = named?.[2] ?? source;
  const name = named?.[1].replace(/^"(.*)"$/, '$1').trim();
  return { email: /^[^\s<>@]+@[^\s<>@]+\.[^\s<>@]+$/.test(email) ? email : '', name: name && name.toLowerCase() !== email.toLowerCase() ? name : '', source };
}
function senderLabel(value, className) {
  const person = senderIdentity(value);
  const sender = element('span', null, className);
  if (!person.email) sender.textContent = person.source || 'Unknown sender';
  else {
    const [mailbox, domain] = person.email.split('@');
    const guessed = /^(no[._-]?reply|do[._-]?not[._-]?reply|newsletter|info|hello|support|marketing|offers)$/i.test(mailbox)
      ? domain : mailbox.replace(/[._-]+/g, ' ');
    const fallback = guessed ? guessed.slice(0, 1).toUpperCase() + guessed.slice(1) : 'Unnamed sender';
    sender.append(element('strong', person.name || fallback), document.createTextNode(` (${person.email})`));
    if (!person.name) sender.title = 'Name inferred from sender address';
  }
  return sender;
}
function senderHeader(message) {
  const line = element('div', null, 'metadata reader-byline');
  const sender = senderLabel(message.sender, 'reader-sender');
  if (message.recipient) sender.append(document.createTextNode(` to ${message.recipient}`));
  const date = element('time', formatDate(message.date));
  if (message.date) date.dateTime = message.date;
  line.append(sender, date);
  return line;
}
const boardReader = $('board-reader');
$('close-board-reader').onclick = clearReader;
boardReader.oncancel = event => { event.preventDefault(); clearReader(); };
boardReader.onclick = event => {
  if (event.target !== boardReader) return;
  const box = boardReader.getBoundingClientRect();
  if (event.clientX < box.left || event.clientX > box.right || event.clientY < box.top || event.clientY > box.bottom) clearReader();
};
async function openMessage(id, row) {
  resetSelection();
  selectionAnchor = selectionRoot(row);
  if (row.closest('.mail-thread')) { selectedMail.add(selectionAnchor); paintSelection(); }
  markPreviousRead(id);
  const ticket = ++state.reader;
  for (const item of $('rows').querySelectorAll('[aria-current]')) item.removeAttribute('aria-current');
  row.setAttribute('aria-current', 'true');
  const back = element('button', 'Back to messages', 'back');
  back.type = 'button';
  back.onclick = () => { clearReader(); row.focus(); };
  if (document.body.classList.contains('assistant-board')) {
    boardReader.dataset.mode = $('board-reader-mode').value;
    boardReader.append($('reader'));
    if (!boardReader.open) boardReader.showModal();
  }
  document.body.classList.add('message-open');
  $('reader').replaceChildren(back, element('p', 'Reading message...', 'placeholder'));
  try {
    const message = await invoke('message', { id });
    if (ticket !== state.reader) return;
    activeRead = messageRows.get(row) || null;
    const body = element('div', null, 'message-body message-plain');
    body.append(window.InkwellMailPreview.readableText(message.body));
    let byline = senderHeader(message);
    $('reader').replaceChildren(back, element('h2', message.subject || '(No subject)'), byline, body);
    const draftFolder = (message.folder || state.folder) === 'drafts';
    if (!draftFolder) {
      const controls = element('div', null, 'theme-actions reader-actions');
      controls.setAttribute('role', 'group');
      controls.setAttribute('aria-label', 'Email actions');
      const quoted = (message.body || '').split('\n').map((line) => `> ${line}`).join('\n');
      controls.append(readerAction('Reply as draft', 'reply', () => window.InkwellDrafts.show(null, {
        recipient: message.sender, subject: /^re:/i.test(message.subject) ? message.subject : `Re: ${message.subject}`,
        body: `\n\n${message.sender} wrote:\n${quoted}`,
      })), readerAction('Forward as draft', 'forward', () => window.InkwellDrafts.show(null, {
        subject: /^(?:fw|fwd):/i.test(message.subject) ? message.subject : `Fwd: ${message.subject}`,
        body: `\n\nForwarded message\nFrom: ${message.sender}\nTo: ${message.recipient}\nSubject: ${message.subject}\n\n${message.body}`,
      })));
      controls.append(readerAction('Create event from email', 'event', () => window.InkwellCalendar.openFromMail({
        title: (message.subject || 'Email follow-up').slice(0, 200),
        notes: [`From: ${message.sender}`, `Received: ${formatDate(message.date)}`, '', message.body].join('\n').slice(0, 10000),
      })));
      $('reader').prepend(controls);
      window.InkwellMailPreview.mount(message, body, controls,
        (allow) => invoke('set_remote_images', { id, html: message.html_body, allow }),
        () => ticket === state.reader, paintReaderIcon,
        activeRead?.outlook_account ? async () => {
          const html = await invoke('load_outlook_html', { id });
          if (html && ticket === state.reader && !senderIdentity(message.sender).name) {
            void invoke('message', { id }).then((fresh) => {
              if (ticket !== state.reader || !senderIdentity(fresh.sender).name) return;
              const enriched = senderHeader(fresh);
              byline.replaceWith(enriched);
              byline = enriched;
              message.sender = fresh.sender;
              const data = messageRows.get(row);
              if (data) data.sender = fresh.sender;
            }).catch(() => {});
          }
          return html;
        } : null);
      const meetingInfo = element('div');
      if (window.InkwellMeeting?.renderEmail(meetingInfo, message)) body.before(meetingInfo);
    }
    if (draftFolder) {
      const draft = await invoke('plain_draft', { id });
      if (ticket !== state.reader) return;
      if (draft) $('reader').prepend(readerAction('Edit draft', 'edit', () => window.InkwellDrafts.show(draft)));
      else $('reader').prepend(element('p', 'Open this draft in the legacy app to edit it.', 'metadata'));
    }
  } catch (error) {
    if (ticket === state.reader) $('reader').replaceChildren(back, element('p', errorMessage(error), 'placeholder'));
  }
}
const mailMenus = window.InkwellMailMenus?.create({
  onError: (error) => window.alert(error?.message || String(error)),
  onFavoritesChange: folders,
});
const mailTabs = new Map();
let lastMove;
const pendingOutlook = new Set();
function openMailTab(key, label, activate) {
  mailTabs.set(key, { label, activate });
  const nav = $('mail-tabs');
  nav.replaceChildren();
  for (const [id, tab] of mailTabs) {
    const group = element('span', null, 'mail-tab');
    group.append(action(tab.label, tab.activate), action('×', () => {
      mailTabs.delete(id);
      group.remove();
      nav.hidden = !mailTabs.size;
    }));
    group.lastElementChild.setAttribute('aria-label', `Close ${tab.label}`);
    nav.append(group);
  }
  nav.hidden = false;
  return activate();
}
async function localMail(operation) {
  const result = await runMailChange(operation, false);
  clearReader();
  await refresh();
  return result;
}
function folderActions(folder) {
  const id = folder.key.startsWith('local-') ? Number(folder.key.slice(6)) : null;
  return {
    openTab: () => openMailTab(folder.key, folder.label, () => select('mail', folder.key)),
    search: () => { select('mail', folder.key, { scope: 'subfolders' }); $('search').focus(); },
    newSubfolder: id ? async () => {
      const name = window.prompt('New subfolder name');
      if (name?.trim()) await localMail({ action: 'create_folder', name, parent: folder.key });
    } : null,
    rename: id ? async () => {
      const name = window.prompt('Rename local folder', folder.label);
      if (name?.trim()) await localMail({ action: 'rename_folder', folder_id: id, name });
    } : null,
    delete: id ? async () => {
      if (window.confirm('Delete this empty local folder?')) await localMail({ action: 'delete_folder', folder_id: id });
    } : null,
    runRules: () => window.InkwellRules.runFolder(state.folders, folder.key),
    markRead: async () => {
      if (!window.confirm(`Mark all cached messages in ${folder.label} as read? Subfolders are not included.`)) return;
      const ticket = state.list;
      reportOperation(`Marking ${folder.label} as read...`);
      try {
        const report = await invoke('mark_folder_read', { folder: folder.key });
        if (ticket === state.list && state.view === 'mail') await refresh();
        else await refreshFolderBadges();
        reportOperation(`${report.changed} marked read, ${report.failed} skipped or failed. ${(report.errors || []).join(' ')}`);
      } catch (error) { reportOperation(errorMessage(error)); }
    },
  };
}
async function composeFromMessage(id, kind) {
  const message = await invoke('message', { id });
  const subject = message.subject || '(No subject)';
  if (kind === 'new') return window.InkwellDrafts.show(null, { subject, body: message.body });
  const addresses = (value) => (value || '').match(/[A-Z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Z0-9.-]+/gi) || [];
  const to = [...new Set([...addresses(message.sender), ...(kind === 'all' ? addresses(message.recipient) : [])])].join(', ');
  return window.InkwellDrafts.show(null, {
    recipient: kind === 'forward' ? '' : to,
    subject: kind === 'forward' ? (/^(fw|fwd):/i.test(subject) ? subject : `Fwd: ${subject}`) : (/^re:/i.test(subject) ? subject : `Re: ${subject}`),
    body: kind === 'forward' ? `\n\nForwarded message\nFrom: ${message.sender}\nTo: ${message.recipient}\nSubject: ${subject}\n\n${message.body}`
      : `\n\n${message.sender} wrote:\n${message.body.split('\n').map((line) => `> ${line}`).join('\n')}`,
  });
}
async function printMail(id) {
  const message = await invoke('message', { id });
  const print = element('article', null, 'print-mail');
  print.append(element('h1', message.subject), element('p', `${message.sender} — ${message.date}`), element('div', message.body, 'message-body'));
  document.body.append(print);
  try { window.print(); } finally { print.remove(); }
}
async function threadAction(row, action, fields) {
  const root = selectionRoot(row);
  const data = messageRows.get(root);
  if (data.thread_count > 500) return reportOperation('Select up to 500 messages in individual view.');
  if (!selectedMail.has(root) || selectedMail.size !== 1) {
    selectedMail.clear();
    selectedMail.add(root);
    selectionAnchor = root;
  }
  if (!data.members) {
    if (data.threadLoading) return reportOperation('Loading thread members. Try again in a moment.');
    await resolveSelection();
  }
  if (!root.isConnected || !selectedMail.has(root) || selectedMail.size !== 1 || !data.members) return;
  const items = data.members;
  const connected = Boolean(data.outlook_account);
  if (items.some(item => connected ? !item.outlook_account : !item.local || item.outlook_account)) {
    return reportOperation('Mixed local and connected thread. Select messages separately in individual view.');
  }
  if (action === 'unsubscribe') return window.InkwellAssistant.start(items.map(item => item.id));
  if (action === 'permanently_delete' && items.some(item => !item.in_trash)) return reportOperation('Select Trash messages separately.');
  await applyBulk({ action, ids: items.map(item => item.id), ...fields }, connected);
}
function messageActions(data, row) {
  const wholeThread = Boolean(row.closest('.mail-thread'));
  const connected = Boolean(data.outlook_account);
  const update = (action, fields = {}) => () => wholeThread ? threadAction(row, action, fields) : localMail({ action, ids: [data.id], ...fields });
  const outlook = (action, fields = {}) => async () => {
    if (wholeThread) return threadAction(row, action, fields);
    const itemKey = `${data.id}`;
    if (pendingOutlook.has(itemKey)) return;
    pendingOutlook.add(itemKey);
    const readerTicket = state.reader, navigationTicket = state.navigation, listTicket = state.list;
    reportOperation('Synchronizing change with Outlook...');
    try {
      const report = await runMailChange({ action, ids: [data.id], ...fields }, true);
      const result = report.items?.[0];
      if (result?.status !== 'synchronized') throw new Error(result?.message || 'Outlook did not confirm this change. Refresh before retrying.');
      if (state.reader === readerTicket && state.navigation === navigationTicket && state.list === listTicket) {
        if (['move', 'trash', 'archive', 'junk', 'not_junk', 'permanently_delete'].includes(action)) clearReader();
        await refresh();
      } else await refreshFolderBadges();
      reportOperation('Change synchronized with Outlook.');
    } catch (error) {
      reportOperation(typeof error === 'string' ? error : error.message);
    } finally { pendingOutlook.delete(itemKey); }
  };
  const destinations = connected ? state.folders.filter((folder) => remoteFolderId(folder.key) && folder.account === data.outlook_account)
    : state.folders.filter((folder) => folder.key.startsWith('local-') || ['inbox', 'archive', 'trash'].includes(folder.key));
  const move = (folder) => async () => {
    if (connected) await outlook('move', { folder_id: remoteFolderId(folder.key) })();
    else await update('move', { folder: folder.key })();
    lastMove = folder;
  };
  const menuItem = (label, run) => ({ label, run });
  return {
    open: () => openMessage(data.id, row),
    openTab: () => openMailTab(`message:${data.id}`, data.subject || '(No subject)', () => openMessage(data.id, row)),
    reply: () => composeFromMessage(data.id, 'reply'),
    replyAll: 'Full recipient headers are not available in this preview.',
    forward: () => composeFromMessage(data.id, 'forward'),
    editAsNew: () => composeFromMessage(data.id, 'new'),
    unsubscribe: () => wholeThread ? threadAction(row, 'unsubscribe', {}) : window.InkwellAssistant.start([data.id]),
    findSender: senderIdentity(data.sender).email ? () => {
      const filters = $('mail-filters').elements;
      filters.unread.checked = filters.starred.checked = false;
      filters.from.value = filters.to.value = '';
      select('mail', state.folder, { query: `from:${senderIdentity(data.sender).email}`, scope: 'all' });
    } : null,
    createRule: senderIdentity(data.sender).email ? () => window.InkwellRules.open(state.folders, {
      ...senderIdentity(data.sender), account: data.outlook_account,
    }) : null,
    addContact: senderIdentity(data.sender).email ? async () => {
      const message = await invoke('message', { id: data.id });
      const sender = senderIdentity(message.sender);
      if (!sender.email) throw new Error('This message does not have a valid sender address.');
      const contacts = await invoke('contacts');
      const existing = contacts.find((person) => person.email.toLowerCase() === sender.email.toLowerCase());
      openContact(existing || null, { name: sender.name || sender.email, email: sender.email });
    } : null,
    markRead: connected ? outlook('set_read', { read: true }) : data.local ? update('set_read', { read: true }) : null,
    markUnread: connected ? outlook('set_read', { read: false }) : data.local ? update('set_read', { read: false }) : null,
    star: connected ? outlook('set_starred', { starred: !data.starred }) : data.local ? update('set_starred', { starred: !data.starred }) : null,
    pin: connected ? outlook('set_pinned', { pinned: !data.pinned }) : data.local ? update('set_pinned', { pinned: !data.pinned }) : null,
    flag: connected ? outlook('set_flagged', { flagged: !data.flagged }) : data.local ? update('set_flagged', { flagged: !data.flagged }) : null,
    archive: connected ? outlook('archive') : data.local ? update('move', { folder: 'archive' }) : null,
    junk: connected ? outlook(data.in_junk ? 'not_junk' : 'junk') : null,
    delete: connected ? (data.in_trash ? async () => {
      if (wholeThread || window.confirm('Permanently delete this email from Outlook? This cannot be undone.')) await outlook('permanently_delete', { confirmed: true })();
    } : outlook('trash')) : data.local && !data.in_trash ? update('move', { folder: 'trash' }) : null,
    move: (connected || data.local) ? destinations.map((folder) => ({ folder, label: folder.label, run: move(folder) })) : null,
    copy: connected ? destinations.map((folder) => ({ folder, label: folder.label, run: outlook('copy', { folder_id: remoteFolderId(folder.key) }) })) : null,
    moveAgain: lastMove && (connected || data.local) && destinations.some((folder) => folder.key === lastMove.key)
      ? { label: lastMove.label, run: move(lastMove) } : null,
    organize: [menuItem('Create event from email', async () => {
      const message = await invoke('message', { id: data.id });
      window.InkwellCalendar.openFromMail({ title: message.subject, notes: message.body });
    })],
    saveAs: () => invoke('save_message_text', { id: data.id }),
    print: () => printMail(data.id),
  };
}
const readerIcons = {
  junk: navPaths.junk,
  pin: 'M9 3h6l-1 5 4 4v2H6v-2l4-4zM12 14v7',
  flag: 'M5 21V4m0 1c5-4 9 4 14 0v10c-5 4-9-4-14 0',
  paperclip: 'M8 12l6-6a3 3 0 0 1 4 4l-8 8a4 4 0 0 1-6-6l8-8m-3 9 6-6',
  star: 'm12 3 2.8 5.7 6.2.9-4.5 4.4 1 6.2-5.5-3-5.5 3 1-6.2L3 9.6l6.2-.9z',
  archive: 'M3 4h18v4H3zM5 8v12h14V8m-9 4h4',
  copy: 'M8 8h12v12H8zM16 8V4H4v12h4',
  reply: 'M10 8V4l-7 7 7 7v-4c5 0 8 1 11 5-1-7-4-11-11-11z',
  forward: 'M14 8V4l7 7-7 7v-4c-5 0-8 1-11 5 1-7 4-11 11-11z',
  event: 'M4 6h16v15H4zM8 3v6m8-6v6M4 11h16m-8 2v6m-3-3h6',
  text: 'M4 5h16M12 5v14m-4 0h8',
  formatted: 'M4 4h16v16H4zM4 9h16m-11 0v11',
  images: 'M3 4h18v16H3zM3 17l6-6 4 4 3-3 5 5M16 8h.01',
  block: 'M3 4h18v16H3zM3 3l18 18',
  edit: 'M12 5H5v15h15v-7M10 15l1-4 8-8 3 3-8 8z',
};
function paintReaderIcon(button, label, glyph) {
  button.classList.add('reader-icon-button');
  button.dataset.glyph = glyph;
  button.replaceChildren(lineIcon(readerIcons[glyph], 'action-icon'));
  button.setAttribute('aria-label', label);
  button.title = label;
}
function readerAction(label, glyph, activate) {
  const button = action(label, activate);
  paintReaderIcon(button, label, glyph);
  return button;
}
function action(label, activate) {
  const button = element('button', label);
  button.type = 'button';
  button.onclick = activate;
  return button;
}
const contactDialog = $('contact-dialog');
const contactForm = $('contact-form');
let contact = null;
let contactBusy = false;
function openContact(row = null, seed = {}) {
  contact = row;
  $('contact-title').textContent = row ? 'Edit contact' : 'New contact';
  $('contact-status').textContent = '';
  for (const field of ['name', 'email', 'company', 'notes']) contactForm.elements[field].value = (row || seed)[field] || '';
  contactDialog.showModal();
}
const peopleAlphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ#';
const peopleSort = new Intl.Collator(undefined, { sensitivity: 'base' });
function renderPeople(contacts) {
  const tools = element('div', null, 'theme-actions people-tools');
  const filter = element('input'); filter.type = 'search'; filter.placeholder = 'Find a person';
  filter.setAttribute('aria-label', 'Find a person');
  tools.append(action('New contact', () => openContact()), filter);
  const directory = element('div', null, 'people-directory');
  const index = element('nav', null, 'people-alphabet'); index.setAttribute('aria-label', 'Contact alphabet');
  const groups = element('div', null, 'people-groups');
  directory.append(index, groups);
  const sorted = [...contacts].sort((a, b) => peopleSort.compare(a.name, b.name));
  function render() {
    index.replaceChildren(); groups.replaceChildren();
    const buckets = new Map();
    const query = filter.value.trim().toLocaleLowerCase();
    for (const person of sorted) {
      if (query && ![person.name, person.email, person.company, person.notes].some((value) => value?.toLocaleLowerCase().includes(query))) continue;
      const letter = person.name.trim().normalize('NFD').replace(/\p{M}/gu, '').charAt(0).toUpperCase();
      const key = /^[A-Z]$/.test(letter) ? letter : '#';
      if (!buckets.has(key)) buckets.set(key, []);
      buckets.get(key).push(person);
    }
    for (const letter of peopleAlphabet) {
      const people = buckets.get(letter);
      const jump = action(letter, () => {
        header.focus({ preventScroll: true });
        header.scrollIntoView({ block: 'start' });
      });
      jump.setAttribute('aria-label', `Jump to contacts: ${letter === '#' ? 'other names' : letter}`);
      jump.disabled = !people; index.append(jump);
      const header = element('h2', letter); header.tabIndex = -1;
      if (!people) continue;
      const section = element('section'); const cards = element('div', null, 'people-cards');
      for (const person of people) cards.append(contactRow(person));
      section.append(header, cards); groups.append(section);
    }
    if (!buckets.size) groups.append(element('p', query ? 'No matching contacts.' : 'No contacts yet.', 'metadata'));
    $('status').textContent = '';
  }
  $('rows').replaceChildren(tools, directory);
  filter.oninput = render;
  render();
}
function contactRow(row) {
  const result = element('article', null, 'people-card');
  const header = element('div', null, 'people-card-header');
  const initials = row.name.trim().split(/\s+/).slice(0, 2).map((part) => [...part][0]).join('').toLocaleUpperCase();
  const avatar = action('', () => picker.click()); avatar.className = 'people-avatar';
  avatar.setAttribute('aria-label', `Change photo for ${row.name}`); avatar.title = 'Change photo or drop an image here';
  function paint() {
    avatar.replaceChildren();
    if (/^data:image\/jpeg;base64,\/9j\/[A-Za-z0-9+/=]+$/.test(row.avatar || '')) {
      const image = element('img'); image.src = row.avatar; image.alt = '';
      image.onerror = () => { avatar.textContent = initials; }; avatar.append(image);
    } else avatar.textContent = initials;
    removePhoto.hidden = !row.avatar;
  }
  const picker = element('input'); picker.type = 'file'; picker.accept = 'image/jpeg,image/png,image/webp'; picker.hidden = true;
  let savingPhoto = false;
  async function savePhoto(file) {
    if (savingPhoto) return;
    savingPhoto = true;
    try {
      let data = null;
      if (file) {
        if (!['image/jpeg', 'image/png', 'image/webp'].includes(file.type) || file.size > 10_000_000) throw Error('Choose a JPEG, PNG or WebP image under 10 MB.');
        const bitmap = await createImageBitmap(file);
        try {
          const canvas = element('canvas'); canvas.width = canvas.height = 256;
          const ctx = canvas.getContext('2d'); ctx.fillStyle = '#fff'; ctx.fillRect(0, 0, 256, 256);
          const size = Math.min(bitmap.width, bitmap.height);
          ctx.drawImage(bitmap, (bitmap.width - size) / 2, (bitmap.height - size) / 2, size, size, 0, 0, 256, 256);
          data = canvas.toDataURL('image/jpeg', .85);
        } finally { bitmap.close(); }
      }
      await invoke('set_contact_avatar', { id: row.id, email: row.email, avatar: data }); row.avatar = data; paint();
    } catch (err) { if (result.isConnected) $('status').textContent = err?.message || errorMessage(err); }
    finally { savingPhoto = false; picker.value = ''; }
  }
  picker.onchange = () => { if (picker.files[0]) void savePhoto(picker.files[0]); };
  result.ondragover = (event) => { if ([...event.dataTransfer.types].includes('Files')) { event.preventDefault(); result.classList.add('photo-drop'); } };
  result.ondragleave = (event) => { if (!result.contains(event.relatedTarget)) result.classList.remove('photo-drop'); };
  result.ondrop = (event) => { event.preventDefault(); result.classList.remove('photo-drop'); if (event.dataTransfer.files[0]) void savePhoto(event.dataTransfer.files[0]); };
  const identity = element('div');
  identity.append(element('h3', row.name), element('p', row.email, 'metadata'));
  if (row.company) identity.append(element('p', row.company, 'people-company'));
  header.append(avatar, identity); result.append(header);
  if (row.notes) result.append(element('p', row.notes, 'contact-notes metadata'));
  const controls = element('div', null, 'theme-actions');
  controls.classList.add('people-card-actions');
  const icon = (label, path, callback) => {
    const button = action('', callback); button.title = label; button.setAttribute('aria-label', label);
    const ns = 'http://www.w3.org/2000/svg'; const svg = document.createElementNS(ns, 'svg'); const stroke = document.createElementNS(ns, 'path');
    svg.setAttribute('viewBox', '0 0 24 24'); svg.setAttribute('aria-hidden', 'true'); stroke.setAttribute('d', path); svg.append(stroke); button.append(svg);
    return button;
  };
  const removePhoto = icon('Remove photo', 'M6 6l12 12M18 6L6 18', () => void savePhoto(null));
  controls.append(icon('Compose to contact', 'M3 5h18v14H3zM3 6l9 7 9-7', () => window.InkwellDrafts.show(null, { recipient: row.email })), icon('Edit', 'M4 20l4-1 12-12-3-3L5 16zM14 7l3 3', () => openContact(row)), removePhoto, icon('Delete', 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13', async () => {
    if (!window.confirm(`Delete ${row.name} from Contacts?`)) return;
    try { await invoke('delete_contact', { id: row.id, prior: row }); if (state.view === 'contacts') await load(); }
    catch (error) { if (state.view === 'contacts') $('status').textContent = errorMessage(error); }
  }));
  result.append(picker, controls); paint();
  return result;
}
$('cancel-contact').onclick = () => { if (!contactBusy) contactDialog.close(); };
contactDialog.addEventListener('cancel', (event) => { if (contactBusy) event.preventDefault(); });
contactForm.onsubmit = async (event) => {
  event.preventDefault();
  if (contactBusy) return;
  contactBusy = true;
  const buttons = [...contactForm.querySelectorAll('button')];
  for (const button of buttons) button.disabled = true;
  try {
    await invoke('save_contact', { id: contact?.id ?? null, prior: contact, fields: Object.fromEntries(new FormData(contactForm)) });
    contactDialog.close();
    if (state.view === 'contacts') await load();
  } catch (error) { $('contact-status').textContent = errorMessage(error); }
  finally { contactBusy = false; for (const button of buttons) button.disabled = false; }
};
$('workspace-heading').append(sectionHeading('workspace', 'Workspace', $('sections')).heading);
const sortGlyph = (oldest = false) => `M5 5h10M5 10h7M5 15h4${oldest ? 'm8 5V10m-4 4 4-4 4 4' : 'm8-5v10m-4-4 4 4 4-4'}`;
for (const [id, path] of Object.entries({
  'submit-search': 'M16 16l5 5M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0z',
  'mail-sort': sortGlyph(),
  'clear-mail-filters': navPaths.trash,
  'clear-from': navPaths.trash,
  'clear-to': navPaths.trash,
  'new-draft': 'M12 5H5v15h15v-7M10 15l1-4 8-8 3 3-8 8z',
  'sync-inbox': 'M20 10a8 8 0 0 0-14-4L3 9m0-5v5h5m-4 5a8 8 0 0 0 14 4l3-3m0 5v-5h-5',
  refresh: 'M20 11a8 8 0 1 0-1.8 6M20 5v6h-6',
})) $(id).prepend(lineIcon(path, 'action-icon'));
for (const button of $('sections').querySelectorAll('button')) {
  decorateNavigation(button, button.textContent.trim(), button.dataset.view);
  button.onclick = () => select(button.dataset.view);
}
$('refresh').onclick = () => { if (state.view !== 'theme') void refresh(); };
$('open-settings').append(lineIcon('M10 2h4l1 3 3 1 3-1 2 4-3 2v3l2 2-2 4-3-1-3 1-1 2H9l-1-3-3-1-2 1-2-4 3-2v-3L2 8l2-4 3 1 2-1zM16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0', 'action-icon'));
$('open-settings').onclick = () => window.InkwellRules.open(state.folders, null, state.folder);
function tickClock() {
  const now = new Date();
  const part = options => now.toLocaleString('en-US', options);
  $('workspace-clock').textContent = `${part({weekday:'short'})}, ${part({month:'short'})} ${String(now.getDate()).padStart(2, '0')}, ${part({hour:'2-digit', minute:'2-digit', hourCycle:'h23'})}`;
  $('workspace-clock').dateTime = now.toISOString();
  setTimeout(tickClock, 60000 - Date.now() % 60000);
}
tickClock();
$('search').addEventListener('keydown', event => { if (event.key === 'Escape') $('search').blur(); });
const syncButton = $('sync-inbox');
const wordmark = $('wordmark-sync');
const syncStatus = $('sync-status');
let syncTimer, syncRequest = 0, renderedSyncTotal = 0, badgeRefresh = 0;
function reportOperation(message) {
  const node = $('operation-status');
  if (node.textContent !== message) node.textContent = node.title = message;
}
function reportSync(message) {
  if (syncStatus.textContent !== message) syncStatus.textContent = syncStatus.title = message;
}
async function refreshFolderBadges() {
  const ticket = ++badgeRefresh;
  const navigation = state.navigation;
  try {
    const result = await invoke('folders');
    if (ticket !== badgeRefresh || navigation !== state.navigation || !Array.isArray(result)) return;
    // Leave keyboard focus and scrolling on the active sidebar element when badges change.
    const focused = document.activeElement;
    if ($('workspace-sidebar').contains(focused)) return;
    state.folders = result;
    folders();
  } catch { /* A later refresh will update the badges. */ }
}
syncButton.title = 'Sync Outlook folders';
syncButton.setAttribute('aria-label', syncButton.title);
wordmark.setAttribute('aria-label', 'Inkwell: Sync Outlook folders');
wordmark.title = 'Double-click to sync Outlook folders (Enter or Space with keyboard)';
const sidebarToggle = $('toggle-sidebar');
sidebarToggle.append(lineIcon('M3 4h18v16H3zM9 4v16M13 9l3 3-3 3', 'action-icon'));
const folderTip = $('folder-tip');
const sidebar = $('workspace-sidebar');
function dismissTip() { folderTip.hidden = true; }
function showTip(event) {
  const row = event.target.closest('button');
  if (document.body.dataset.sidebar !== 'collapsed' || !row) return dismissTip();
  const box = row.getBoundingClientRect();
  folderTip.textContent = row.title || row.getAttribute('aria-label') || row.textContent;
  folderTip.hidden = false;
  folderTip.style.left = `${sidebar.getBoundingClientRect().right + 6}px`;
  folderTip.style.top = `${Math.max(4, Math.min(innerHeight - folderTip.offsetHeight - 4, box.top + (box.height - folderTip.offsetHeight) / 2))}px`;
}
sidebar.addEventListener('pointerover', showTip);
sidebar.addEventListener('focusin', showTip);
for (const event of ['scroll', 'pointerleave', 'pointerdown', 'focusout', 'contextmenu']) sidebar.addEventListener(event, dismissTip);
window.addEventListener('blur', dismissTip);
window.addEventListener('resize', dismissTip);
function setSidebar(collapsed) {
  dismissTip();
  document.body.dataset.sidebar = collapsed ? 'collapsed' : 'expanded';
  sidebarToggle.setAttribute('aria-expanded', String(!collapsed));
  sidebarToggle.setAttribute('aria-label', collapsed ? 'Expand sidebar' : 'Collapse sidebar');
  sidebarToggle.title = sidebarToggle.getAttribute('aria-label');
}
const splitter = $('sidebar-splitter');
const sidebarMin = 150;
const sidebarMax = () => Math.min(560, Math.max(sidebarMin, Math.floor(innerWidth * .42)));
function sizeSidebar(value, persist = false) {
  const width = Math.max(sidebarMin, Math.min(sidebarMax(), Math.round(value)));
  document.body.style.setProperty('--sidebar-preferred', `${width}px`);
  updateSplitter();
  if (persist) try { localStorage.setItem('inkwell.sidebar.width', String(width)); } catch {}
}
function updateSplitter() {
  splitter.setAttribute('aria-valuemin', String(sidebarMin));
  splitter.setAttribute('aria-valuemax', String(sidebarMax()));
  splitter.setAttribute('aria-valuenow', String(Math.round($('workspace-sidebar').getBoundingClientRect().width)));
}
let draggingSidebar;
splitter.onpointerdown = (event) => {
  if (event.button !== 0) return;
  const edge = $('workspace-sidebar').getBoundingClientRect().right;
  draggingSidebar = { id: event.pointerId, delta: edge - event.clientX };
  splitter.setPointerCapture(event.pointerId);
  splitter.classList.add('dragging');
  event.preventDefault();
};
splitter.onpointermove = (event) => {
  if (draggingSidebar?.id === event.pointerId) sizeSidebar(event.clientX + draggingSidebar.delta);
};
function finishSidebarDrag(event) {
  if (draggingSidebar?.id !== event.pointerId) return;
  draggingSidebar = null;
  splitter.classList.remove('dragging');
  sizeSidebar($('workspace-sidebar').getBoundingClientRect().width, true);
}
splitter.onpointerup = splitter.onpointercancel = splitter.onlostpointercapture = finishSidebarDrag;
splitter.onkeydown = (event) => {
  const width = $('workspace-sidebar').getBoundingClientRect().width;
  const sizes = { ArrowLeft: width - 12, ArrowRight: width + 12, Home: sidebarMin, End: sidebarMax() };
  if (!Object.hasOwn(sizes, event.key)) return;
  event.preventDefault();
  sizeSidebar(sizes[event.key], true);
};
window.addEventListener('resize', updateSplitter);
let initiallyCollapsed = false;
try { initiallyCollapsed = (localStorage.getItem('inkwell.sidebar') ?? (innerWidth <= 520 ? 'collapsed' : 'expanded')) === 'collapsed'; } catch {}
setSidebar(initiallyCollapsed);
try {
  const saved = Number(localStorage.getItem('inkwell.sidebar.width'));
  if (saved >= sidebarMin && saved <= 560) document.body.style.setProperty('--sidebar-preferred', `${saved}px`);
} catch {}
updateSplitter();
sidebarToggle.onclick = () => {
  setSidebar(sidebarToggle.getAttribute('aria-expanded') === 'true');
  updateSplitter();
  try { localStorage.setItem('inkwell.sidebar', document.body.dataset.sidebar); } catch {}
};
function setSyncBusy(busy) {
  syncButton.disabled = wordmark.disabled = busy;
  document.documentElement.dataset.syncing = String(busy);
}
function showInboxJob(job) {
  setSyncBusy(Boolean(job?.running));
  if (!job) { reportSync('Ready'); return; }
  const counts = `${job.pages} pages scanned, ${job.inserted} messages added` + (job.rules_applied ? `, ${job.rules_applied} rule actions applied` : '');
  const folder = job.folder_id ? state.folders.find((f) => f.key === `remote:${job.folder_id}`)?.label || 'selected folder' : null;
  const label = folder ? `Outlook folder (${folder})` : 'Outlook folders';
  reportSync(job.running ? `Syncing ${label}: ${counts}` : job.errors.length
    ? `${label} sync incomplete: ${counts}. ${job.errors.join(' ')}` : job.more_available
      ? `${label}: ${counts}. Background sync will continue.` : `${label} sync pass complete: ${counts}.`);
  // Do not interrupt reading or reset a scrolled list during automatic updates.
  const focus = document.activeElement;
  const syncChanges = (job.total_inserted || 0) + (job.total_updated || 0);
  if (!selectedMail.size && syncChanges > renderedSyncTotal && state.view === 'mail' &&
      !document.body.classList.contains('message-open') && $('index').scrollTop === 0 &&
      !$('index').contains(focus) && !$('workspace-sidebar').contains(focus)) {
    renderedSyncTotal = syncChanges;
    void refresh();
  }
}
async function pollInboxJob() {
  const ticket = ++syncRequest;
  let delay = 2500;
  try {
    const job = await invoke('inbox_job_status');
    if (ticket !== syncRequest) return;
    showInboxJob(job);
    if (job?.running) delay = 1000;
  } catch (error) {
    if (ticket !== syncRequest) return;
    reportSync('Outlook sync status unavailable; retrying.');
  } finally {
    if (ticket === syncRequest) syncTimer = setTimeout(pollInboxJob, delay);
  }
}
function remoteFolderId(key) {
  return /^remote:[1-9]\d*$/.test(key) ? Number(key.slice(7)) : null;
}
async function startInboxSync(folderId = null) {
  if (syncButton.disabled) return;
  ++syncRequest;
  clearTimeout(syncTimer);
  setSyncBusy(true);
  try { showInboxJob(await invoke('start_inbox_job', { folderId })); }
  catch (error) { setSyncBusy(false); reportSync(errorMessage(error)); }
  finally { syncTimer = setTimeout(pollInboxJob, 1000); }
}
syncButton.onclick = () => startInboxSync(state.view === 'mail' ? remoteFolderId(state.folder) : null);
wordmark.ondblclick = () => startInboxSync();
wordmark.onclick = (event) => { if (event.detail === 0) void startInboxSync(); };
void pollInboxJob();
function applyMailFilters() {
  const sort = $('mail-filters').elements.order;
  $('mail-sort').title = sort.title = `Sort mail: ${sort.selectedOptions[0].textContent}`;
  $('mail-sort').querySelector('path').setAttribute('d', sortGlyph(sort.value === 'oldest'));
  state.offset = 0;
  clearReader();
  if (['mail', 'search'].includes(state.view)) void load();
}
for (const name of ['from', 'to']) {
  $(`clear-${name}`).onclick = () => {
    const field = $('mail-filters').elements[name];
    if (field.value) { field.value = ''; applyMailFilters(); }
    field.focus();
  };
}
$('mail-filters').onchange = applyMailFilters;
$('mail-filters').onreset = () => setTimeout(applyMailFilters, 0);
$('mail-filters').onsubmit = (event) => { event.preventDefault(); applyMailFilters(); };
$('search-form').onsubmit = (event) => {
  event.preventDefault();
  const query = $('search').value.trim();
  const scope = $('search-scope').value;
  select(scope === 'workspace' && query ? 'search' : 'mail', state.folder, { query, scope });
};
let nextPage = null;
const mailObserver = new IntersectionObserver((entries) => {
  if (entries.some((entry) => entry.isIntersecting)) void appendMailPage();
}, { root: $('index'), rootMargin: '0px 0px 120px 0px' });
$('retry-mail-page').onclick = appendMailPage;
async function appendMailPage() {
  const page = nextPage;
  if (!page || page.loading) return;
  page.loading = true;
  mailObserver.unobserve($('mail-tail'));
  $('retry-mail-page').hidden = true;
  $('mail-tail-status').textContent = 'Loading more messages...';
  try {
    const result = await invoke('messages', { ...page.args, offset: page.offset });
    if (page !== nextPage || page.ticket !== state.list) return;
    $('rows').append(...groupedRows(result.rows, page.args, page.cursor));
    page.offset += result.rows.length;
    $('mail-tail-status').textContent = '';
    if (result.more && result.rows.length) mailObserver.observe($('mail-tail'));
    else { nextPage = null; $('mail-tail').hidden = true; }
  } catch (error) {
    if (page !== nextPage) return;
    $('mail-tail-status').textContent = errorMessage(error);
    $('retry-mail-page').hidden = false;
  } finally { page.loading = false; }
}
window.addEventListener('inkwell-draft-saved', () => {
  if (state.view === 'mail' && state.folder === 'drafts') { clearReader(); void load(); }
});
const home = $('start-page');
let startup = 'mail';
try {
  const saved = localStorage.getItem('inkwell.home');
  if (saved === 'assistant') startup = saved;
  else if (remoteFolderId(saved || '')) { startup = saved; state.folder = saved; }
} catch {}
function homeKey() {
  return state.view === 'mail' && remoteFolderId(state.folder) ? state.folder : state.view;
}
function updateHome() {
  const active = startup === homeKey();
  home.setAttribute('aria-pressed', String(active));
  home.title = active ? 'Current start page' : 'Set as start page';
  home.setAttribute('aria-label', home.title);
}
home.onclick = () => {
  try { localStorage.setItem('inkwell.home', homeKey()); }
  catch { reportOperation('Could not save start page.'); return; }
  startup = homeKey();
  updateHome();
};
$('dashboard-tab').onclick = () => select('admin');
$('assistant-tab').onclick = () => select('assistant');
home.append(lineIcon('M2 11L12 3l10 8M5 9v12h5v-7h4v7h5V9', 'action-icon'));
$('only-unread').append(lineIcon('M14 5H2v15h20v-8M2 6l10 8 5-4M22 5a3 3 0 1 1-6 0 3 3 0 1 1 6 0', 'action-icon'));
$('time-tool').prepend(lineIcon(navPaths.calendar, 'action-icon'));
if (startup === 'assistant') select('assistant');
void refresh();
