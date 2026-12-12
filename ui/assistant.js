'use strict';
window.InkwellAssistant = (() => {
  const get = id => document.getElementById(id);
  const status = get('assistant-status'), toggle = get('assistant-enable');
  const monitor = get('assistant-monitor'), jobs = get('assistant-jobs');
  let snapshot, timer, generation = 0;
  const active = job => ['queued', 'running', 'paused', 'review', 'held'].includes(job.state);
  function show() {
    if (!get('rules-dialog').open) get('open-settings').click();
    get('plugins-tab').click();
  }
  function render(data) {
    const previous = snapshot;
    snapshot = data;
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
  monitor.onclick = show;
  get('plugins-tab').addEventListener('click', () => void control('status'));
  void control('status');
  function start(ids) {
    if (!snapshot?.enabled) { show(); return; }
    if (!window.confirm(`Unsubscribe using ${ids.length} selected message(s)? Only proceed for trusted senders. Visiting a link may confirm your address. A submitted request cannot be undone.`)) return;
    show();
    void control('start', { ids });
  }
  return { start };
})();
