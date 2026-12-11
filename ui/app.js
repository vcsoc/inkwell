'use strict';
const $ = (id) => document.getElementById(id);
const state = { view: 'mail', folder: 'inbox', folders: [], search: '', scope: 'folder', offset: 0, list: 0, reader: 0, navigation: 0 };
const pageSize = 50;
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
  state.reader++;
  $('reader').replaceChildren(element('p', 'Select a message to read it here.', 'placeholder'));
  document.body.classList.remove('message-open');
}
const navPaths = {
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
  for (const [key, { button, parents }] of folderRows) {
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
    const groupKey = JSON.stringify([kind, folder.account]);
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
  contents.append(element('h2', 'All Folders', 'folder-tree-title'));
  folderRows.clear();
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
          folderRows.set(folder.key, { button: row, parents });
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
    contents.append(header.heading, children);
  }
  $('folders').replaceChildren(contents);
  markFolder();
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
  for (const button of $('sections').querySelectorAll('button')) {
    button.setAttribute('aria-pressed', String(button.dataset.view === view));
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
    if (!result.some((folder) => folder.key === state.folder)) {
      select(state.view, 'inbox');
      return;
    }
    folders();
    if (list === state.list) await load();
  } catch (error) {
    if (ticket === state.navigation && list === state.list) $('status').textContent = errorMessage(error);
  }
}
function mailRow(data) {
  const row = element('button', null, 'mail-row');
  row.type = 'button';
  if (data.unread) row.classList.add('unread');
  const sender = element('span', data.sender || '(Unknown sender)', 'sender');
  const date = element('time', formatDate(data.date), 'date');
  const subject = element('span', data.subject || '(No subject)', 'subject');
  if (data.has_attachments === true) {
    const clip = element('span', ' 📎', 'date');
    clip.title = 'Has attachments';
    clip.setAttribute('aria-label', 'Has attachments');
    subject.append(clip);
  }
  if (data.starred) subject.append(element('span', ' [Starred]', 'date'));
  row.append(sender, date, subject);
  row.onclick = () => openMessage(data.id, row);
  return row;
}
function item(title, detail) {
  const row = element('article', null, 'record');
  row.append(element('strong', title), element('p', detail));
  return row;
}
function formatDate(value) {
  if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return value;
  const date = new Date(value);
  return Number.isNaN(+date) ? value : date.toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
}
async function load() {
  const ticket = ++state.list;
  const { view, folder, search, offset, scope } = state;
  if (view === 'theme') {
    $('title').textContent = 'Theme Studio';
    $('pages').hidden = true;
    $('status').textContent = '';
    $('rows').replaceChildren();
    window.InkwellTheme.mount($('rows'));
    return;
  }
  if (view === 'calendar') {
    $('title').textContent = 'Calendar';
    $('pages').hidden = true;
    $('status').textContent = '';
    $('rows').replaceChildren();
    window.InkwellCalendar.mount($('rows'), state.date);
    return;
  }
  const isMail = ['mail', 'search'].includes(view);
  $('title').textContent = view === 'search' ? 'Workspace search' : view === 'mail' ? state.folders.find((item) => item.key === folder)?.label || 'Inbox' : 'People';
  $('status').textContent = 'Reading workspace...';
  $('rows').replaceChildren();
  $('pages').hidden = true;
  try {
    const controls = $('mail-filters').elements;
    const filters = { unread: controls.unread.checked, starred: controls.starred.checked, from: controls.from.value || null, to: controls.to.value || null, oldest: controls.order.value === 'oldest' };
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
    const rows = result.rows.map(mailRow);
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
    if (isMail) {
      $('pages').hidden = !(offset || result.more);
      $('previous').disabled = offset === 0;
      $('next').disabled = !result.more;
    }
  } catch (error) {
    if (ticket === state.list) $('status').textContent = errorMessage(error);
  }
}
async function openMessage(id, row) {
  const ticket = ++state.reader;
  for (const item of $('rows').querySelectorAll('[aria-current]')) item.removeAttribute('aria-current');
  row.setAttribute('aria-current', 'true');
  const back = element('button', 'Back to messages', 'back');
  back.type = 'button';
  back.onclick = () => { clearReader(); row.focus(); };
  document.body.classList.add('message-open');
  $('reader').replaceChildren(back, element('p', 'Reading message...', 'placeholder'));
  try {
    const message = await invoke('message', { id });
    if (ticket !== state.reader) return;
    const body = element('div', message.body, 'message-body');
    $('reader').replaceChildren(back, element('h2', message.subject || '(No subject)'),
      element('p', `${message.sender} to ${message.recipient}`, 'metadata'),
      element('time', formatDate(message.date), 'metadata'), body);
    const draftFolder = (message.folder || state.folder) === 'drafts';
    if (!draftFolder) {
      const controls = element('div', null, 'theme-actions reader-actions');
      controls.setAttribute('role', 'group');
      controls.setAttribute('aria-label', 'Email actions');
      const quoted = (message.body || '').split('\n').map((line) => `> ${line}`).join('\n');
      controls.append(action('Reply as draft', () => window.InkwellDrafts.show(null, {
        recipient: message.sender, subject: /^re:/i.test(message.subject) ? message.subject : `Re: ${message.subject}`,
        body: `\n\n${message.sender} wrote:\n${quoted}`,
      })), action('Forward as draft', () => window.InkwellDrafts.show(null, {
        subject: /^(?:fw|fwd):/i.test(message.subject) ? message.subject : `Fwd: ${message.subject}`,
        body: `\n\nForwarded message\nFrom: ${message.sender}\nTo: ${message.recipient}\nSubject: ${message.subject}\n\n${message.body}`,
      })));
      controls.append(action('Create event from email', () => window.InkwellCalendar.openFromMail({
        title: (message.subject || 'Email follow-up').slice(0, 200),
        notes: [`From: ${message.sender}`, `Received: ${formatDate(message.date)}`, '', message.body].join('\n').slice(0, 10000),
      })));
      $('reader').prepend(controls);
      window.InkwellMailPreview.mount(message, body, controls,
        (allow) => invoke('set_remote_images', { id, html: message.html_body, allow }),
        () => ticket === state.reader);
    }
    if (draftFolder) {
      const draft = await invoke('plain_draft', { id });
      if (ticket !== state.reader) return;
      if (draft) $('reader').prepend(action('Edit draft', () => window.InkwellDrafts.show(draft)));
      else $('reader').prepend(element('p', 'Open this draft in the legacy app to edit it.', 'metadata'));
    }
  } catch (error) {
    if (ticket === state.reader) $('reader').replaceChildren(back, element('p', errorMessage(error), 'placeholder'));
  }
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
function openContact(row = null) {
  contact = row;
  $('contact-title').textContent = row ? 'Edit contact' : 'New contact';
  $('contact-status').textContent = '';
  for (const field of ['name', 'email', 'company', 'notes']) contactForm.elements[field].value = row?.[field] || '';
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
  'clear-mail-filters': 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13m-8 4v5m4-5v5',
  'new-draft': 'M12 5H5v15h15v-7M10 15l1-4 8-8 3 3-8 8z',
  'sync-inbox': 'M20 10a8 8 0 0 0-14-4L3 9m0-5v5h5m-4 5a8 8 0 0 0 14 4l3-3m0 5v-5h-5',
  refresh: 'M20 11a8 8 0 1 0-1.8 6M20 5v6h-6',
})) $(id).prepend(lineIcon(path, 'action-icon'));
for (const button of $('sections').querySelectorAll('button')) {
  decorateNavigation(button, button.textContent.trim(), button.dataset.view);
  button.onclick = () => select(button.dataset.view);
}
$('refresh').onclick = () => { if (state.view !== 'theme') void refresh(); };
const syncButton = $('sync-inbox');
const wordmark = $('wordmark-sync');
const syncStatus = $('sync-status');
const syncNotice = $('sync-notice');
let syncTimer, syncRequest = 0, noticeDismissed = false;
$('dismiss-sync').onclick = () => { noticeDismissed = true; syncNotice.hidden = true; };
const sidebarToggle = $('toggle-sidebar');
function setSidebar(collapsed) {
  document.body.dataset.sidebar = collapsed ? 'collapsed' : 'expanded';
  sidebarToggle.setAttribute('aria-expanded', String(!collapsed));
  sidebarToggle.setAttribute('aria-label', collapsed ? 'Expand sidebar' : 'Collapse sidebar');
  sidebarToggle.title = sidebarToggle.getAttribute('aria-label');
}
let initiallyCollapsed = false;
try { initiallyCollapsed = (localStorage.getItem('inkwell.sidebar') ?? (innerWidth <= 520 ? 'collapsed' : 'expanded')) === 'collapsed'; } catch {}
setSidebar(initiallyCollapsed);
sidebarToggle.onclick = () => {
  setSidebar(sidebarToggle.getAttribute('aria-expanded') === 'true');
  try { localStorage.setItem('inkwell.sidebar', document.body.dataset.sidebar); } catch {}
};
function setSyncBusy(busy) {
  syncButton.disabled = wordmark.disabled = busy;
  document.documentElement.dataset.syncing = String(busy);
}
function showInboxJob(job) {
  if (!job) return;
  setSyncBusy(job.running);
  syncNotice.hidden = noticeDismissed;
  const counts = `${job.pages} pages scanned, ${job.inserted} messages added`;
  syncStatus.textContent = job.running ? `Syncing Outlook Inbox: ${counts}` : job.errors.length
    ? `Inbox sync incomplete: ${counts}. ${job.errors.join(' ')}` : `Outlook Inbox sync complete: ${counts}.`;
  clearTimeout(syncTimer);
  if (job.running) syncTimer = setTimeout(pollInboxJob, 1000);
  else if (job.inserted && state.view === 'mail') void refresh();
}
async function pollInboxJob() {
  const ticket = ++syncRequest;
  try {
    const job = await invoke('inbox_job_status');
    if (ticket === syncRequest) showInboxJob(job);
  } catch (error) {
    if (ticket !== syncRequest) return;
    syncNotice.hidden = noticeDismissed;
    syncStatus.textContent = 'Outlook sync status unavailable; retrying.';
    syncTimer = setTimeout(pollInboxJob, 2500);
  }
}
async function startInboxSync() {
  if (syncButton.disabled) return;
  ++syncRequest;
  clearTimeout(syncTimer);
  setSyncBusy(true);
  noticeDismissed = false;
  try { showInboxJob(await invoke('start_inbox_job')); }
  catch (error) { setSyncBusy(false); syncNotice.hidden = false; syncStatus.textContent = errorMessage(error); }
}
syncButton.onclick = startInboxSync;
wordmark.ondblclick = startInboxSync;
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
$('mail-filters').onchange = applyMailFilters;
$('mail-filters').onreset = () => setTimeout(applyMailFilters, 0);
$('mail-filters').onsubmit = (event) => { event.preventDefault(); applyMailFilters(); };
$('search-form').onsubmit = (event) => {
  event.preventDefault();
  const query = $('search').value.trim();
  const scope = $('search-scope').value;
  select(scope === 'workspace' && query ? 'search' : 'mail', state.folder, { query, scope });
};
$('previous').onclick = () => { state.offset = Math.max(0, state.offset - pageSize); clearReader(); void load(); };
$('next').onclick = () => { state.offset += pageSize; clearReader(); void load(); };
window.addEventListener('inkwell-draft-saved', () => {
  if (state.view === 'mail' && state.folder === 'drafts') { clearReader(); void load(); }
});
void refresh();
