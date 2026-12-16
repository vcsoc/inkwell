(() => {
  const get = id => document.getElementById(id);
  const dialog = get('accounts'), form = get('gmail-form'), status = get('gmail-status');
  const list = get('accounts-list'), rows = get('gmail-rows'), reader = get('gmail-reader');
  const request = data => window.__TAURI__.core.invoke('gmail_account', { request: data });
  let email = '', offset = 0, generation = 0, preview = 0;
  const fields = form.elements;
  let custom = false;
  function setup(other) {
    custom = other;
    reset('');
    get('incoming').hidden = get('incoming').disabled = !other;
    get('gmail-help').hidden = get('gmail-tip').hidden = other;
    get('address-label').textContent = other ? 'Email address' : 'Gmail address';
    get('password-label').textContent = other ? 'Password' : 'Google app password';
    get('connect-heading').textContent = get('connect-submit').textContent = other ? 'Connect account' : 'Connect Gmail';
    fields.smtpHost.value = other ? '' : 'smtp.gmail.com';
    fields.address.focus();
  }
  fields.protocol.onchange = fields.security.onchange = () => {
    const tls = fields.security.value === 'tls';
    fields.port.value = fields.protocol.value === 'imap' ? (tls ? 993 : 143) : (tls ? 995 : 110);
  };
  fields.smtpSecurity.onchange = () => { fields.smtpPort.value = fields.smtpSecurity.value === 'tls' ? 465 : 587; };
  fields.outgoing.onchange = () => {
    get('outgoing-settings').disabled = get('outgoing-settings').hidden = !fields.outgoing.checked;
  };
  function reset(address) {
    generation++;
    preview++;
    email = address;
    form.inert = false;
    form.reset();
    fields.outgoing.onchange();
    get('smtp-compose').hidden = true;
    form.hidden = !!email;
    get('gmail-tools').hidden = !email;
    get('gmail-email').textContent = email;
    get('gmail-pages').hidden = get('gmail-mail').hidden = true;
    rows.replaceChildren(); delete rows.dataset.snapshot; reader.replaceChildren();
    status.textContent = '';
    for (const button of list.children) button.setAttribute('aria-pressed', String(button.textContent === email));
    return generation;
  }
  function accounts(addresses) {
    list.replaceChildren();
    for (const address of addresses) {
      const button = document.createElement('button');
      button.textContent = address;
      button.setAttribute('aria-pressed', String(address === email));
      button.onclick = () => load(address, 0);
      list.append(button);
    }
  }
  async function openMessage(row, validity, button) {
    const ticket = ++preview;
    for (const b of rows.children) b.setAttribute('aria-pressed', String(b === button));
    reader.textContent = 'Loading message…';
    try {
      const result = await request({ action: 'read', email, uid: row.uid, validity });
      if (ticket !== preview) return;
      reader.textContent = [row.subject, row.from, row.date, '', result.text, result.limited ? '\nPreview truncated.' : ''].join('\n');
      reader.scrollTop = 0;
    } catch (error) { if (ticket === preview) reader.textContent = String(error); }
  }
  async function load(address, page, password, settings) {
    const ticket = password ? ++generation : reset(address);
    if (password) {
      email = address;
      form.inert = true;
      fields.secret.value = fields.smtpSecret.value = '';
    } else form.inert = false;
    offset = page;
    status.textContent = password ? 'Checking mail servers…' : 'Loading inbox…';
    get('gmail-remove').disabled = !!password;
    try {
      const data = await request({ action: password ? 'add' : 'read', email, offset, password, settings });
      if (ticket !== generation) return;
      if (password) {
        reset(address);
        accounts([...new Set([...Array.from(list.children, b => b.textContent), address])]);
      }
      display(data);
    } catch (error) {
      if (ticket !== generation) return;
      if (password) { email = ''; form.inert = false; }
      status.textContent = String(error);
    }
  }
  function display(data) {
      rows.replaceChildren();
      rows.dataset.snapshot = JSON.stringify(data.rows);
      get('smtp-compose').hidden = !data.smtp;
      get('gmail-remove').disabled = false;
      status.textContent = data.total ? '' : 'Inbox is empty.';
      get('gmail-pages').hidden = get('gmail-mail').hidden = !data.total && !offset;
      get('gmail-count').textContent = `${offset + Number(!!data.rows.length)}–${offset + data.rows.length} of ${data.total}`;
      get('gmail-prev').disabled = !offset;
      get('gmail-next').disabled = offset + 40 >= data.total;
      for (const row of data.rows) {
        const button = document.createElement('button');
        button.classList.toggle('unread', row.unread);
        button.textContent = `${row.from}\n${row.subject || '(No subject)'}`;
        button.title = row.date;
        button.onclick = () => openMessage(row, data.validity, button);
        rows.append(button);
      }
      rows.scrollTop = 0;
  }
  const open = get('accounts-open');
  open.append(lineIcon('M15 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M3 21v-2a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v2M20 5v6m-3-3h6', 'action-icon'));
  open.onclick = async () => {
    setup(false);
    const ticket = generation;
    list.replaceChildren();
    dialog.showModal();
    try {
      const addresses = await request({ action: 'list' });
      if (ticket === generation) accounts(addresses);
    } catch (error) { if (ticket === generation) status.textContent = String(error); }
  };
  dialog.onclose = () => reset('');
  get('accounts-back').onclick = () => dialog.close();
  get('accounts-add').onclick = () => setup(false);
  get('accounts-custom').onclick = () => setup(true);
  get('gmail-help').onclick = () => window.__TAURI__.core.invoke('open_external_link', { url: 'https://myaccount.google.com/apppasswords' }).catch(error => { status.textContent = String(error); });
  form.onsubmit = event => {
    event.preventDefault();
    const address = fields.address.value.trim().toLowerCase();
    const settings = custom ? {
      protocol: fields.protocol.value, host: fields.host.value.trim(), port: Number(fields.port.value),
      security: fields.security.value, user: fields.user.value || address,
    } : { protocol: 'imap', host: 'imap.gmail.com', port: 993, security: 'tls', user: address };
    if (fields.outgoing.checked) {
      if (!fields.smtpSecret.value && settings.host !== fields.smtpHost.value.trim() &&
          !confirm('Use the incoming password on ' + fields.smtpHost.value.trim() + ' for sending?')) return;
      settings.smtp = { host: fields.smtpHost.value.trim(), port: Number(fields.smtpPort.value),
        security: fields.smtpSecurity.value, user: fields.smtpUser.value || address,
        password: fields.smtpSecret.value || fields.secret.value };
    }
    load(address, 0, fields.secret.value, settings);
  };
  const compose = get('smtp-dialog'), draft = get('smtp-form');
  get('smtp-compose').onclick = () => {
    draft.reset();
    get('smtp-from').textContent = 'From ' + email;
    get('smtp-result').textContent = '';
    compose.showModal();
  };
  get('smtp-cancel').onclick = () => compose.close();
  compose.oncancel = event => { if (draft.inert) event.preventDefault(); };
  draft.onsubmit = async event => {
    event.preventDefault();
    if (draft.inert) return;
    const message = { to: draft.elements.recipient.value, subject: draft.elements.subject.value, body: draft.elements.body.value };
    draft.inert = true;
    get('smtp-result').textContent = 'Sending…';
    try {
      const result = await request({ action: 'send', email, message });
      if (!result.sent) throw Error('Delivery not confirmed. Check the server before retrying.');
      compose.close();
      status.textContent = 'Message accepted by SMTP server.';
    } catch (error) { get('smtp-result').textContent = String(error); }
    finally { draft.inert = false; }
  };
  let checking = false;
  setInterval(async () => {
    if (checking || !dialog.open || !email || !form.hidden || offset || compose.open || document.hidden) return;
    const ticket = generation;
    checking = true;
    try {
      const page = await request({ action: 'read', email, offset: 0 });
      if (ticket !== generation) return;
      if (rows.dataset.snapshot !== JSON.stringify(page.rows)) {
        if (reader.textContent || rows.scrollTop || rows.contains(document.activeElement)) {
          status.textContent = 'Inbox changed. Refresh to see updates.';
        } else display(page);
      }
    } catch (error) { if (ticket === generation) status.textContent = String(error); }
    finally { checking = false; }
  }, 120000);
  get('gmail-refresh').onclick = () => load(email, 0);
  get('gmail-prev').onclick = () => load(email, Math.max(0, offset - 40));
  get('gmail-next').onclick = () => load(email, offset + 40);
  get('gmail-remove').onclick = async () => {
    if (!confirm(`Remove ${email} from Inkwell? Revoke any app passwords separately with your provider.`)) return;
    const ticket = ++generation;
    try {
      const addresses = await request({ action: 'remove', email });
      if (ticket === generation) { reset(''); accounts(addresses); }
    } catch (error) { if (ticket === generation) status.textContent = String(error); }
  };
})();
