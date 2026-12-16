(() => {
  const get = id => document.getElementById(id);
  const dialog = get('accounts'), form = get('gmail-form'), status = get('gmail-status');
  const list = get('accounts-list'), rows = get('gmail-rows'), reader = get('gmail-reader');
  const request = data => window.__TAURI__.core.invoke('gmail_account', { request: data });
  let email = '', offset = 0, generation = 0, preview = 0;
  function reset(address) {
    generation++;
    preview++;
    email = address;
    form.reset();
    form.hidden = !!email;
    get('gmail-tools').hidden = !email;
    get('gmail-email').textContent = email;
    get('gmail-pages').hidden = get('gmail-mail').hidden = true;
    rows.replaceChildren(); reader.replaceChildren();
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
  async function load(address, page, password) {
    const ticket = reset(address);
    offset = page;
    status.textContent = password ? 'Connecting to Gmail…' : 'Loading inbox…';
    get('gmail-remove').disabled = !!password;
    try {
      const data = await request({ action: password ? 'add' : 'read', email, offset, password });
      if (ticket !== generation) return;
      if (password) accounts([...new Set([...Array.from(list.children, b => b.textContent), address])]);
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
    } catch (error) {
      if (ticket !== generation) return;
      if (password) { reset(''); form.elements.address.value = address; }
      status.textContent = String(error);
    }
  }
  const open = get('accounts-open');
  open.append(lineIcon('M15 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M3 21v-2a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v2M20 5v6m-3-3h6', 'action-icon'));
  open.onclick = async () => {
    const ticket = reset('');
    list.replaceChildren();
    dialog.showModal();
    try {
      const addresses = await request({ action: 'list' });
      if (ticket === generation) accounts(addresses);
    } catch (error) { if (ticket === generation) status.textContent = String(error); }
  };
  dialog.onclose = () => reset('');
  get('accounts-back').onclick = () => dialog.close();
  get('accounts-add').onclick = () => { reset(''); form.elements.address.focus(); };
  get('gmail-help').onclick = () => window.__TAURI__.core.invoke('open_external_link', { url: 'https://myaccount.google.com/apppasswords' }).catch(error => { status.textContent = String(error); });
  form.onsubmit = event => {
    event.preventDefault();
    load(form.elements.address.value.trim().toLowerCase(), 0, form.elements.secret.value);
  };
  get('gmail-refresh').onclick = () => load(email, 0);
  get('gmail-prev').onclick = () => load(email, Math.max(0, offset - 40));
  get('gmail-next').onclick = () => load(email, offset + 40);
  get('gmail-remove').onclick = async () => {
    if (!confirm(`Remove ${email} from Inkwell? To revoke its app password, also remove it in Google Account settings.`)) return;
    const ticket = ++generation;
    try {
      const addresses = await request({ action: 'remove', email });
      if (ticket === generation) { reset(''); accounts(addresses); }
    } catch (error) { if (ticket === generation) status.textContent = String(error); }
  };
})();
