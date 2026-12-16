'use strict';
window.InkwellRules = (() => {
  const byId = id => document.getElementById(id);
  const dialog = byId('rules-dialog'), form = byId('rule-form'), fields = form.elements;
  const list = byId('rules-list'), status = byId('rule-status'), create = byId('new-rule');
  let folders = [], editing = null, busy = false, running = false;
  const runner = byId('rule-runner'), folderSelect = byId('rule-folder'), runAll = byId('run-rules');
  const bar = byId('rule-progress');
  async function run(rule = null) {
    if (busy || running) return;
    const folder = folderSelect.value, subfolders = byId('rule-subfolders').checked;
    const label = folderSelect.selectedOptions[0]?.textContent;
    if (!folder || !window.confirm(`Run ${rule ? `“${rule.name}”` : 'all enabled rules'} on cached Outlook messages in ${label}${subfolders ? ' and its subfolders' : ''}? Matching messages will be changed in Outlook.`)) return;
    running = true; runner.inert = list.inert = true; create.disabled = true;
    status.textContent = `Running rules on ${label}…`;
    reportOperation(status.textContent);
    try {
      bar.hidden = false;
      bar.removeAttribute('value');
      const progress = new window.__TAURI__.core.Channel();
      progress.onmessage = ([done,total]) => {
        if (!total) return;
        bar.max = total;
        bar.value = done;
        status.textContent = 'Running rules on ' + label + ' · ' + done + ' of ' + total;
      };
      const result = await window.__TAURI__.core.invoke('run_mail_rules', { folder, subfolders, ruleId: rule?.id ?? null, progress });
      bar.value = bar.max;
      status.textContent = `${result.matched} matched · ${result.changed} changed · ${result.failed} failed. ${result.errors.join(' ')}`;
      if (result.changed) {
        if (state.view === 'mail' || state.view === 'search') { clearReader(); void refresh(); }
        else void refreshFolderBadges();
      }
    } catch (error) { status.textContent = String(error); }
    finally { bar.hidden = true; running = false; runner.inert = list.inert = false; create.disabled = !folders.length; reportOperation(status.textContent); }
  }
  runAll.onclick = () => void run();
  function action(label, callback) {
    const el = document.createElement('button');
    const paths = {
      'Run this rule': 'M6 3l14 9-14 9z', Disable: 'M6 4h4v16H6zM14 4h4v16h-4z',
      Enable: 'M4 12l5 5L20 6', Edit: 'M4 16L17 3l4 4L8 20l-5 1zM14 6l4 4', Delete: navPaths.trash,
    };
    el.type = 'button'; el.title = label; el.onclick = callback;
    el.className = 'mini-tool';
    el.setAttribute('aria-label', label);
    el.append(lineIcon(paths[label], 'action-icon'));
    return el;
  }
  function destinations(selected) {
    const move = fields.action.value === 'move';
    fields.destination.disabled = !move;
    fields.destination.parentElement.hidden = !move;
    fields.destination.replaceChildren(new Option('Choose a folder', ''));
    for (const folder of folders) {
      if (folder.account === fields.account.value && !['inbox', 'drafts', 'outbox'].includes(folder.role)) {
        fields.destination.add(new Option(folder.label, folder.key.slice(7)));
      }
    }
    if (selected) fields.destination.value = String(selected);
  }
  function showList() {
    form.hidden = true; runner.hidden = list.hidden = create.hidden = false;
    editing = null; status.textContent = '';
  }
  function edit(rule) {
    editing = rule;
    form.reset(); form.hidden = false; runner.hidden = list.hidden = create.hidden = true;
    status.textContent = '';
    if (rule) {
      for (const key of ['name', 'account', 'field', 'action']) fields[key].value = rule[key];
      fields.pattern.value = rule.contains;
      fields.enabled.checked = rule.enabled;
    }
    destinations(rule?.destination);
    fields.name.focus();
  }
  function render(rules) {
    showList(); list.replaceChildren();
    runAll.disabled = !rules.some(rule => rule.enabled);
    if (!rules.length) list.textContent = 'No email rules yet.';
    for (const rule of rules) {
      const row = document.createElement('article'); row.className = 'record';
      const title = document.createElement('strong'); title.textContent = rule.name;
      const info = document.createElement('p');
      const target = folders.find(folder => folder.key === `remote:${rule.destination}`);
      info.textContent = `${rule.account} · ${rule.field} contains “${rule.contains}” → ${rule.action}${rule.destination ? ' ' + (target?.label || '(folder unavailable)') : ''}`;
      const controls = document.createElement('div'); controls.className = 'theme-actions';
      const runOne = action('Run this rule', () => void run(rule));
      runOne.disabled = !rule.enabled;
      controls.append(runOne, action(rule.enabled ? 'Disable' : 'Enable', () => manage('save', { ...rule, enabled: !rule.enabled })),
        action('Edit', () => edit(rule)), action('Delete', () => {
          if (window.confirm(`Delete “${rule.name}” and cancel pending actions?`)) void manage('delete', rule);
        }));
      const header = document.createElement('header');
      header.append(title, controls);
      row.append(header, info);
      if (rule.pending || rule.failed) {
        const note = document.createElement('p');
        note.textContent = `${rule.pending} pending · ${rule.failed} failed. ${rule.last_error || ''}`;
        row.append(note);
      }
      list.append(row);
    }
    if (!folders.length) status.textContent = 'No connected Outlook folders found.';
  }
  async function manage(command, rule = null) {
    if (busy) return;
    busy = true; dialog.setAttribute('aria-busy', 'true');
    list.inert = form.inert = true; create.disabled = true;
    try { render(await window.__TAURI__.core.invoke('manage_mail_rules', { command, rule })); }
    catch (error) { status.textContent = String(error); }
    finally {
      busy = false; dialog.removeAttribute('aria-busy');
      list.inert = form.inert = false; create.disabled = !folders.length;
    }
  }
  fields.account.onchange = fields.action.onchange = () => destinations();
  form.onsubmit = event => {
    event.preventDefault();
    void manage('save', { id: editing?.id ?? null, revision: editing?.revision ?? 0,
      name: fields.name.value, account: fields.account.value, field: fields.field.value,
      contains: fields.pattern.value, action: fields.action.value, enabled: fields.enabled.checked,
      destination: fields.action.value === 'move' ? Number(fields.destination.value) : null });
  };
  create.onclick = () => edit(null);
  byId('cancel-rule').onclick = showList;
  byId('close-rules').onclick = () => { if (!busy) dialog.close(); };
  dialog.oncancel = event => { if (busy) event.preventDefault(); };
  byId('about-github').onclick = async event => {
    event.preventDefault();
    byId('about-error').textContent = '';
    try { await window.__TAURI__.core.invoke('open_external_link', { url: event.currentTarget.href }); }
    catch (error) { byId('about-error').textContent = String(error); }
  };
  const tabs = [...dialog.querySelectorAll('[role=tab]')];
  function activate(tab) {
    for (const item of tabs) {
      const active = item === tab;
      item.tabIndex = active ? 0 : -1;
      item.setAttribute('aria-selected', String(active));
      byId(item.getAttribute('aria-controls')).hidden = !active;
    }
    tab.focus();
  }
  tabs.forEach((tab, index) => {
    tab.onclick = () => activate(tab);
    tab.onkeydown = event => {
      if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
      event.preventDefault();
      activate(tabs[event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1 : (index + (event.key === 'ArrowDown' ? 1 : -1) + tabs.length) % tabs.length]);
    };
  });
  dialog.onclose = () => {
    window.InkwellTheme.revert();
    byId('appearance-panel').replaceChildren();
  };
  async function open(all, sender = null, key = 'inbox', runMode = false) {
    if (running) { dialog.showModal(); activate(byId('email-rules')); return; }
    folderSelect.replaceChildren(...all.map(folder => new Option([folder.account, folder.label].filter(Boolean).join(' / '), folder.key)));
    folderSelect.value = key;
    byId('rule-subfolders').checked = true;
    folders = all.filter(folder => folder.account && folder.key.startsWith('remote:'));
    fields.account.replaceChildren(...[...new Set(folders.map(folder => folder.account))].map(account => new Option(account, account)));
    showList(); list.replaceChildren();
    window.InkwellLocations?.settings(byId('locations-panel'));
    window.InkwellTheme.mount(byId('appearance-panel'));
    window.__TAURI__.core.invoke('plugin:app|version').then(version => {
      byId('about-version').textContent = 'Version ' + version;
    }).catch(() => { byId('about-version').textContent = 'Version unavailable'; });
    dialog.showModal();
    activate(sender || runMode ? byId('email-rules') : tabs[0]);
    await manage('list');
    if (sender && dialog.open && folders.length) {
      edit(null);
      fields.name.value = `From ${sender.name || sender.email}`.slice(0, fields.name.maxLength);
      fields.field.value = 'sender';
      fields.pattern.value = sender.email;
      if (sender.account) fields.account.value = sender.account;
      else if (fields.account.options.length > 1) fields.account.selectedIndex = -1;
      destinations();
      fields.name.select();
    }
  }
  return { open, runFolder: (all, key) => open(all, null, key, true) };
})();
