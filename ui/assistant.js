'use strict';
window.InkwellAssistant = (() => {
  const get = id => document.getElementById(id);
  const status = get('assistant-status'), toggle = get('assistant-enable');
  const monitor = get('assistant-monitor'), jobs = get('assistant-jobs');
  let snapshot, timer, generation = 0;
  const active = job => ['queued', 'running', 'paused', 'review', 'held'].includes(job.state);
  let section = 'mail', makeRow, analysisTimer, analysisTicket = 0, mode = 'status';
  const panels = { mail: 'analysis-panel', activity: 'activity-panel', setup: 'model-panel' };
  const shades = { Urgent: '#d94a52', Opportunities: '#009681', Advertisements: '#c47c12', Junk: '#a36b8d', Other: '#4989be' };
  const mounted = () => !get('assistant-page').hidden;
  let board = false, sourceGroups = [], overrides = {};
  const layout = get('assistant-layout'), readerMode = get('board-reader-mode');
  try {
    board = localStorage.getItem('inkwell.assistant.layout') === 'board';
    readerMode.value = localStorage.getItem('inkwell.assistant.reader') === 'modal' ? 'modal' : 'drawer';
    overrides = JSON.parse(localStorage.getItem('inkwell.assistant.corrections') || '{}') || {};
  } catch {}
  readerMode.onchange = () => localStorage.setItem('inkwell.assistant.reader', readerMode.value);
  function applyLayout() {
    document.body.classList.toggle('assistant-board', mounted() && board && section === 'mail');
    layout.title = board ? 'Switch to list view' : 'Switch to board view';
    layout.setAttribute('aria-label', layout.title);
    layout.setAttribute('aria-pressed', String(board));
    layout.replaceChildren(lineIcon(board ? 'M3 5h18M3 12h18M3 19h18' : 'M3 4h4v16H3zM10 4h4v10h-4zM17 4h4v13h-4z', 'action-icon'));
  }
  layout.onclick = () => {
    board = !board;
    clearReader(); resetSelection(); switchPanel('mail');
    try { localStorage.setItem('inkwell.assistant.layout', board ? 'board' : 'list'); } catch {}
    get('rows').querySelectorAll('details').forEach(group => group.open = true);
  };
  function senderKey(item) {
    const email = senderIdentity(item.sender).email.toLowerCase();
    return email && JSON.stringify([item.outlook_account || 'local', email]);
  }
  let dragged = null;
  function endDrag() {
    dragged = null;
    get('rows').querySelectorAll('.drop-target').forEach(el => el.classList.remove('drop-target'));
  }
  function bindColumn(blade, name) {
    blade.ondragover = event => {
      if (!dragged || dragged.name === name) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = 'move';
      blade.classList.add('drop-target');
    };
    blade.ondragleave = event => {
      if (!blade.contains(event.relatedTarget)) blade.classList.remove('drop-target');
    };
    blade.ondrop = event => {
      if (!dragged || dragged.name === name) return;
      event.preventDefault();
      const next = { ...overrides, [dragged.item.identity]: name };
      endDrag();
      try { localStorage.setItem('inkwell.assistant.corrections', JSON.stringify(next)); }
      catch { reportOperation('Could not save this category change.'); return; }
      overrides = next;
      blade.open = true;
      resetSelection();
      drawGroups(sourceGroups);
      reportOperation(`Assistant category changed to ${name}.`);
    };
  }
  function correct(item, name) {
    const modal = get('category-edit'), choice = get('category-choice'), remember = get('category-remember');
    const sender = senderKey(item);
    choice.replaceChildren(...Object.keys(shades).map(label => new Option(label, label)));
    choice.value = name;
    remember.disabled = !sender;
    remember.checked = Boolean(sender && overrides[sender]);
    get('category-subject').textContent = `${item.sender} · ${item.subject}`;
    get('category-error').textContent = '';
    function save(reset) {
      const next = { ...overrides };
      const key = item.identity;
      if (!key) { get('category-error').textContent = 'Refresh the message and try again.'; return; }
      if (reset) delete next[key]; else next[key] = choice.value;
      if (sender && remember.checked && !reset) next[sender] = { name: choice.value, since: Date.now() };
      else if (sender) delete next[sender];
      try { localStorage.setItem('inkwell.assistant.corrections', JSON.stringify(next)); }
      catch { get('category-error').textContent = 'Could not save this correction.'; return; }
      overrides = next; modal.close(); resetSelection(); drawGroups(sourceGroups);
    }
    get('category-form').onsubmit = event => { event.preventDefault(); save(false); };
    get('category-reset').onclick = () => save(true);
    get('category-cancel').onclick = () => modal.close();
    modal.showModal();
  }
  function switchPanel(next) {
    section = next;
    applyLayout();
    for (const [name, panel] of Object.entries(panels)) {
      get(panel).hidden = section !== name;
      get(`assistant-${name}`).setAttribute('aria-pressed', String(section === name));
    }
    get('group-filters').hidden = next !== 'mail';
    get('rows').hidden = next !== 'mail';
    get('index').scrollTop = 0;
  }
  function show(next) {
    if (get('rules-dialog').open) get('rules-dialog').close();
    if (!mounted()) get('assistant-tab').click();
    switchPanel(next);
  }
  function leave() {
    endDrag();
    document.body.classList.remove('assistant-board');
    clearTimeout(analysisTimer);
    clearInterval(clock);
    analysisTicket++;
    get('rows').hidden = false;
  }
  function mount(row) {
    makeRow = row;
    switchPanel('mail');
    void control('status');
    void analyze('status');
    void settings('get');
  }
  const unread = get('only-unread'), period = get('group-time');
  function refilter() {
    resetSelection();
    drawGroups(sourceGroups);
  }
  unread.onclick = () => {
    const active = unread.getAttribute('aria-pressed') !== 'true';
    unread.setAttribute('aria-pressed', String(active));
    unread.title = active ? 'Show all messages' : 'Show unread only';
    refilter();
  };
  period.onchange = () => {
    const label = period.selectedOptions[0].textContent;
    get('time-tool').title = period.title = 'Timeframe: ' + label;
    get('time-tool').classList.toggle('filtered', period.value !== 'all');
    refilter();
  };
  function dateRange() {
    const start = new Date();
    start.setHours(0,0,0,0);
    const end = new Date(start);
    end.setDate(end.getDate() + 1);
    switch (period.value) {
      case 'week': case 'previous':
        start.setDate(start.getDate() - (start.getDay() + 6) % 7);
        if (period.value === 'previous') {
          end.setTime(start.getTime());
          start.setDate(start.getDate() - 7);
        }
        break;
      case 'month': start.setDate(1); break;
      case 'quarter': {
        const day = start.getDate();
        start.setMonth(start.getMonth() - 2, 0);
        start.setDate(Math.min(day, start.getDate()));
        break;
      }
    }
    return [+start, +end];
  }
  function drawGroups(groups) {
    const [start,end] = dateRange();
    const unreadOnly = unread.getAttribute('aria-pressed') === 'true';
    sourceGroups = groups;
    const grouped = new Map(groups.map(group => [group.name, []]));
    for (const group of groups) for (const item of group.rows) {
      if (unreadOnly && !item.unread) continue;
      if (period.value !== 'all') {
        const date = Date.parse(item.date);
        if (!(date >= start && date < end)) continue;
      }
      const rule = overrides[senderKey(item)];
      const label = overrides[item.identity] || (rule && Date.parse(item.date) >= rule.since ? rule.name : null);
      (grouped.get(label) || grouped.get(group.name)).push(item);
    }
    const parent = get('rows');
    for (const [name, entries] of grouped) {
      const group = { name, rows: entries };
      let blade = [...parent.children].find(el => el.dataset.name === group.name);
      if (!blade) {
        blade = document.createElement('details'); blade.open = true;
        blade.className = 'assistant-category'; blade.dataset.name = group.name;
        blade.style.setProperty('--category', shades[group.name] || shades.Other);
        bindColumn(blade, name);
        blade.append(document.createElement('summary'), document.createElement('div'));
        parent.append(blade);
      }
      const list = blade.lastElementChild;
      blade.firstElementChild.textContent = `${group.name} · ${group.rows.length}`;
      const rows = group.rows.slice().sort((a,b) => Date.parse(b.date) - Date.parse(a.date) || b.id - a.id);
      const signature = JSON.stringify(rows.map(row => [row.id, row.identity, row.unread, row.date, row.subject, row.sender]));
      if (blade.signature === signature) continue;
      blade.signature = signature;
      const old = new Map([...list.children].map(card => [card.querySelector('.mail-row')?.dataset.messageId, card]));
      list.replaceChildren();
      let limit = 0;
      const more = document.createElement('button'); more.type = 'button'; more.textContent = 'Show more';
      function append() {
        more.remove();
        const batch = rows.slice(limit, limit + 30);
        for (const item of batch) {
          const existing = old.get(String(item.id));
          const version = JSON.stringify(item);
          if (existing?.assistantVersion === version) { list.append(existing); continue; }
          const card = makeRow(item, () => correct(item, name));
          card.assistantVersion = version;
          const row = card.querySelector('.mail-row');
          row.draggable = true;
          row.ondragstart = event => {
            if (!board || !item.identity) { event.preventDefault(); return; }
            dragged = { item, name };
            event.dataTransfer.effectAllowed = 'move';
            event.dataTransfer.setData('text/plain', 'Inkwell category');
          };
          row.ondragend = endDrag;
          list.append(card);
        }
        limit += batch.length;
        if (limit < rows.length) list.append(more);
      }
      more.onclick = append;
      append();
      if (!rows.length) list.textContent = 'No messages in this group yet.';
    }
  }
  const config = get('classification-settings');
  const engine = get('classification-engine');
  const promptField = get('classification-prompt');
  const conditionFields = Object.entries(shades).map(([name, color]) => {
    const label = document.createElement('label');
    label.textContent = name;
    label.style.setProperty('--category', color);
    const field = document.createElement('textarea');
    field.rows = 2; field.maxLength = 400; field.required = true;
    label.append(field); get('classification-conditions').append(label);
    return field;
  });
  engine.onchange = () => {
    get('engine-description').textContent = engine.value === 'laya'
      ? 'Single-pass English classification. First analysis sets up a private CPU runtime and downloads the encoder. Qwen still handles unsubscribe requests.'
      : 'Local Qwen3 4B. Best for custom instructions and multilingual mail; each decision can take several seconds.';
  };
  async function settings(command) {
    const feedback = get('classification-feedback');
    const input = { engine: engine.value, prompt: promptField.value.trim(), conditions: conditionFields.map(field => field.value.trim()) };
    if (command !== 'get' && !window.confirm('Apply these settings and clear previous classification suggestions? Your emails will not change.')) return;
    config.inert = true;
    try {
      const values = await window.__TAURI__.core.invoke('classification_settings', { command, input: command === 'save' ? input : null });
      if (!values?.conditions) return;
      engine.value = values.engine; engine.onchange();
      promptField.value = values.prompt;
      conditionFields.forEach((field, i) => { field.value = values.conditions[i]; });
      feedback.textContent = command === 'get' ? '' : command === 'reset' ? 'Defaults restored.' : 'Classification settings saved.';
      if (command !== 'get' && mounted()) void analyze('status');
    } catch (error) { feedback.textContent = String(error); }
    finally { config.inert = false; }
  }
  config.onsubmit = event => { event.preventDefault(); void settings('save'); };
  get('classification-reset').onclick = () => void settings('reset');
  let clock, stage = '', since = 0;
  function setStage(text) {
    clearInterval(clock);
    const el = get('analysis-stage');
    el.hidden = !text;
    if (!text) return;
    stage = text; since = performance.now();
    const tick = () => { el.textContent = `${stage} · ${Math.floor((performance.now() - since) / 1000)}s`; };
    tick(); clock = setInterval(tick, 1000);
  }
  function showCounts(result) {
    const progress = get('analysis-progress');
    progress.hidden = !result.running && !result.total;
    progress.max = Math.max(1, result.total);
    progress.value = result.analyzed;
    get('analysis-status').textContent = result.error || `${result.analyzed} of ${result.total} analyzed`;
  }
  async function analyze(command) {
    clearTimeout(analysisTimer);
    const ticket = ++analysisTicket;
    const button = get('analyze-mail');
    button.disabled = true;
    try {
      const events = [];
      let current;
      if (command === 'start') setStage('Preparing local analysis');
      const progress = window.__TAURI__.core.Channel ? new window.__TAURI__.core.Channel() : null;
      function receive(event) {
        if (!mounted() || ticket !== analysisTicket) return;
        if (!current) { events.push(event); return; }
        if (event.stage) setStage(event.stage);
        if (event.row) {
          const group = current.groups.find(group => group.name === event.group);
          if (group && !group.rows.some(row => row.id === event.row.id)) {
            group.rows.push(event.row); current.analyzed++;
            showCounts(current); drawGroups(current.groups);
          }
        }
        if (event.finished) void analyze('status');
      }
      if (progress) progress.onmessage = receive;
      const result = await window.__TAURI__.core.invoke('assistant_categories', { command, progress });
      if (!mounted() || ticket !== analysisTicket) return;
      mode = result.running ? 'stop' : 'start';
      button.textContent = result.running ? 'Stop analysis' : 'Analyze inbox';
      current = result;
      showCounts(result);
      drawGroups(result.groups);
      if (!result.running) setStage('');
      else {
        setStage('Working locally');
        if (command !== 'start' || !progress) analysisTimer = setTimeout(() => analyze('status'), 2500);
      }
      events.forEach(receive);
    } catch (error) {
      if (ticket === analysisTicket) { setStage(''); get('analysis-status').textContent = String(error); }
    } finally { if (ticket === analysisTicket) button.disabled = false; }
  }
  for (const name of Object.keys(panels)) get(`assistant-${name}`).onclick = () => switchPanel(name);
  get('analyze-mail').onclick = () => {
    if (!snapshot?.enabled) return switchPanel('setup');
    void analyze(mode === 'stop' ? 'stop' : 'start');
  };
  get('assistant-shortcut').onclick = () => show('setup');
  function render(data) {
    const previous = snapshot;
    snapshot = data;
    if (JSON.stringify(previous?.unsubscribed) !== JSON.stringify(data.unsubscribed)) {
      window.dispatchEvent(new Event('inkwell-unsubscribed'));
    }
    const waiting = data.jobs.filter(active).length;
    const confirmed = data.jobs.filter(j => j.state === 'confirmed').length;
    toggle.textContent = data.setup ? 'Cancel setup' : data.enabled ? 'Disable assistant' : 'Enable assistant';
    status.textContent = data.status || 'Disabled';
    monitor.hidden = !data.jobs.length;
    monitor.textContent = `Unsubscribe: ${confirmed}/${data.jobs.length} confirmed${waiting ? ` · ${waiting} active` : ''}`;
    get('assistant-summary').textContent = `${confirmed} confirmed · ${waiting} active · ${data.jobs.length - confirmed - waiting} unconfirmed or stopped`;
    get('assistant-stop').disabled = !waiting;
    get('assistant-pause').disabled = !waiting;
    get('assistant-pause').textContent = data.jobs.some(job => ['held', 'paused'].includes(job.state)) ? 'Resume all' : 'Pause all';
    get('assistant-clear').disabled = data.jobs.length === waiting;
    if (previous && JSON.stringify(previous.jobs) === JSON.stringify(data.jobs)) return;
    const expanded = new Set([...jobs.querySelectorAll('details[open]')].map(d => d.dataset.id));
    jobs.replaceChildren();
    for (const job of [...data.jobs].reverse()) {
      const row = document.createElement('article'); row.className = 'record';
      const title = document.createElement('strong'); title.textContent = job.title;
      const state = document.createElement('p'); state.textContent = `${job.state}: ${job.log.at(-1) || ''}`;
      const buttons = document.createElement('div'); buttons.className = 'theme-actions';
      function add(label, command) {
        const button = document.createElement('button'); button.type = 'button'; button.textContent = label;
        button.onclick = () => void control(command, { job: job.id }); buttons.append(button);
      }
      if (job.state === 'running') add('Pause', 'pause');
      if (job.state === 'paused') add('Resume', 'resume');
      if (job.state === 'review') add('Approve destination', 'approve');
      if (['paused', 'review', 'unconfirmed'].includes(job.state)) add('Review in browser', 'open');
      if (active(job)) add('Stop', 'stop');
      const details = document.createElement('details'); details.dataset.id = String(job.id); details.open = expanded.has(details.dataset.id);
      const summary = document.createElement('summary'); summary.textContent = 'Activity log';
      const log = document.createElement('pre'); log.textContent = job.log.join('\n'); details.append(summary, log);
      row.append(title, state, buttons, details); jobs.append(row);
    }
  }
  async function control(command, args = {}) {
    const ticket = ++generation;
    clearTimeout(timer);
    try {
      const data = await window.__TAURI__.core.invoke('assistant_control', { command, ...args });
      if (ticket !== generation || !Array.isArray(data?.jobs)) return;
      render(data);
    } catch (error) {
      if (ticket === generation) status.textContent = String(error);
    } finally {
      if (ticket === generation && (snapshot?.setup || snapshot?.jobs.some(active))) timer = setTimeout(() => control('status'), 900);
    }
  }
  toggle.onclick = () => void control(snapshot?.enabled || snapshot?.setup ? 'disable' : 'enable');
  get('assistant-pause').onclick = () => void control(get('assistant-pause').textContent === 'Resume all' ? 'resume_all' : 'pause_all');
  get('assistant-stop').onclick = () => void control('stop_all');
  get('assistant-clear').onclick = () => void control('clear');
  monitor.onclick = () => show('activity');
  void control('status');
  function start(ids) {
    if (!snapshot?.enabled) { show('setup'); return; }
    if (!window.confirm(`Unsubscribe using ${ids.length} selected message(s)? Only proceed for trusted senders. Visiting a link may confirm your address. A submitted request cannot be undone.`)) return;
    show('activity');
    void control('start', { ids });
  }
  return { start, mount, leave, unsubscribedAt: email => snapshot?.unsubscribed?.[email.toLowerCase()] };
})();
