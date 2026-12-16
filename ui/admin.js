'use strict';
window.InkwellAdmin = (() => {
  const node = (tag, text, cls) => {
    const el = document.createElement(tag);
    if (text != null) el.textContent = text;
    if (cls) el.className = cls;
    return el;
  };
  const num = n => n.toLocaleString();
  const stamp = seconds => seconds ? new Date(seconds * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' }) : 'Not recorded';
  let ticket = 0, timer;
  function leave() { ticket++; clearTimeout(timer); }
  function chart(values, label, accent) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 600 160'); svg.setAttribute('preserveAspectRatio', 'none');
    svg.setAttribute('role', 'img'); svg.setAttribute('aria-label', label);
    const shape = (tag, attrs) => {
      const item = document.createElementNS(svg.namespaceURI, tag);
      for (const [key,value] of Object.entries(attrs)) item.setAttribute(key, value);
      svg.append(item); return item;
    };
    const max = Math.max(1, ...values.map(v => v.total));
    const step = 600 / Math.max(1, values.length);
    for (let y = 10; y <= 150; y += 35) shape('path', { d: `M0 ${y}H600`, stroke: 'currentColor', opacity: '.12' });
    values.forEach(({ total, part, title }, i) => {
      const x = i * step + step * .16, width = step * .68;
      for (const [amount, fill] of [[total, accent], [part, '#efa44d']]) {
        const height = amount / max * 138;
        if (height) shape('rect', { x, y: 150-height, width, height, rx: 3, fill });
      }
      const hint = document.createElementNS(svg.namespaceURI, 'title'); hint.textContent = title;
      shape('rect', { x: i*step, y: 0, width: step, height: 155, fill: 'transparent' }).append(hint);
    });
    return svg;
  }
  function panel(title, subtitle, cls = '') {
    const box = node('section', null, `admin-panel ${cls}`);
    box.append(node('h2', title), node('p', subtitle, 'metadata')); return box;
  }
  function table(headers, rows) {
    const wrap = node('div', null, 'admin-table'); const t = node('table');
    const head = t.createTHead().insertRow();
    for (const label of headers) head.append(node('th', label));
    const body = t.createTBody();
    for (const cells of rows) {
      const tr = body.insertRow();
      for (const value of cells) tr.append(node('td', value));
    }
    wrap.append(t); return wrap;
  }
  function draw(root, data) {
    const { mail, rules, process, assistant, classifier, history } = data;
    const sync = data.sync || {};
    const grid = node('div', null, 'admin-grid');
    const top = node('div', null, 'admin-top');
    top.append(node('span', '●  LIVE   /   ON DEVICE'), node('time', `Updated ${new Date(data.time * 1000).toLocaleTimeString()}`));
    const metrics = node('div', null, 'admin-metrics');
    const sum = field => rules.reduce((total, rule) => total + rule[field], 0);
    for (const [name, value, note] of [
      ['Cached mail', num(mail.total), `${num(mail.starred)} favorites`],
      ['Unread', num(mail.unread), `${Math.round(100 * mail.unread / Math.max(1, mail.total))}% of cached mail`],
      ['Rule actions', num(sum('changed')), `${sum('pending')} pending · ${sum('failed')} failed`],
      ['Process memory', process.memory == null ? '—' : `${Math.round(process.memory / 1024)} MB`, `${process.threads.length || '—'} threads · PID ${process.id}`],
    ]) {
      const card = node('div'); card.append(node('span', name), node('strong', value), node('small', note)); metrics.append(card);
    }
    const volume = panel('Mailbox volume', 'Last 14 days · teal: read · amber: unread · excludes Sent and Drafts');
    const days = mail.days.map(d => ({ total:d.amount, part:d.unread, title:`${d.day}: ${d.amount} messages, ${d.unread} unread` }));
    volume.append(chart(days, 'Daily mail volume', '#169d94'), node('small', `${mail.days[0].day}   →   ${mail.days.at(-1).day}  ·  Peak ${Math.max(...days.map(d => d.total))} messages/day`));
    const workers = panel('Worker activity', 'Current background tasks');
    for (const [label, value] of [
      ['Outlook sync', sync.running ? 'Running' : sync.errors?.length ? 'Needs attention' : 'Idle'],
      ['Rule engine', `${rules.filter(r => r.running).length} running`], ['Inbox classifier', classifier],
      ['AI assistant', assistant.setup ? 'Preparing' : assistant.enabled ? 'Ready' : 'Disabled'], ['Unsubscribe', `${assistant.active} active · ${assistant.confirmed} confirmed`],
    ]) {
      const line = node('div', null, 'admin-line'); line.append(node('span', label), node('b', value)); workers.append(line);
    }
    const passes = panel('Sync pulse', `Last pass: ${stamp(history.at(-1)?.time)} · ${num(sync.total_inserted || 0)} messages added this session`);
    if (history.length) {
      passes.append(chart(history.map(p => ({ total: p.pages, part: 0, title:`${stamp(p.time)} · ${p.pages} pages · ${p.added} added · ${p.errors} errors` })), 'Pages per sync pass', '#528ae6'), node('small', `${history.length} recent passes · ${history.reduce((n,p)=>n+p.errors,0)} reported errors`));
    } else passes.append(node('p', 'Waiting for the first sync pass.'));
    if (sync.errors?.length) passes.append(node('p', sync.errors.join(' '), 'admin-alert'));
    const rulePanel = panel('Email rules', 'Recorded totals by rule · changes require Outlook confirmation', 'admin-wide');
    if (rules.length) rulePanel.append(table(['Rule', 'State', 'Last run', 'Matched', 'Changed', 'Pending', 'Failed'], rules.map(r => [r.name, r.running ? 'Running' : r.enabled ? 'Enabled' : 'Disabled', stamp(r.last_run), r.matched, r.changed, r.pending, r.failed])));
    else rulePanel.append(node('p', 'No rules yet. Add one in Settings → Email rules.'));
    const threads = panel('Process threads', `Inkwell process ${process.id} · Linux thread snapshot`);
    if (process.threads.length) threads.append(table(['Thread', 'ID', 'Status'], process.threads.map(t => [t.name,t.id,t.state])));
    else threads.append(node('p', 'Thread details unavailable on this platform.'));
    grid.append(volume, workers, rulePanel, passes, threads);
    const scrolls = [...root.querySelectorAll('.admin-table')].map(el => [el.scrollTop,el.scrollLeft]);
    root.replaceChildren(top,metrics,grid);
    root.querySelectorAll('.admin-table').forEach((el,i) => { if (scrolls[i]) [el.scrollTop,el.scrollLeft] = scrolls[i]; });
  }
  function mount(root) {
    const id = ++ticket;
    async function refresh() {
      try {
        const data = await window.__TAURI__.core.invoke('dashboard');
        if (ticket === id) draw(root, data);
      } catch (error) { if (ticket === id) root.replaceChildren(node('p', String(error))); }
      if (ticket === id) timer = setTimeout(refresh, 5000);
    }
    void refresh();
  }
  return { mount, leave };
})();
