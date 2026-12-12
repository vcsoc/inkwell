'use strict';
window.InkwellMailPreview = (() => {
  const htmlNamespace = 'http://www.w3.org/1999/xhtml';
  const formattedTags = new Set(('address article b blockquote br caption center code dd del div dl dt em h1 h2 h3 h4 h5 h6 hr i li ol p pre s section small span strong sub sup table tbody td tfoot th thead tr u ul').split(' '));
  const discard = new Set(('applet audio button canvas embed form frame frameset head iframe input link meta noscript object script select style template textarea title video').split(' '));

  function httpsImage(value) {
    if (!value) return null;
    try {
      const url = new URL(value);
      // Only external HTTPS hostnames. Never resolve a relative URL against the app.
      if (url.protocol === 'https:' && !url.username && !url.password && !url.port &&
          /\.[a-z][a-z0-9-]*\.?$/i.test(url.hostname) && !/\.(local|localhost|internal|home\.arpa)\.?$/i.test(url.hostname)) return url.href;
    } catch {}
    return null;
  }

  // Only copy bounded layout values. Never apply sender CSS, URLs or positioning.
  function layout(source, target) {
    for (const key of ['width', 'height']) {
      const value = source.getAttribute(key) || source.style[key];
      const match = /^(\d{1,4})(px|%)?$/.exec(value);
      if (!match || !Number(match[1])) continue;
      if (match[2] === '%' && key === 'width') target.style.width = `${Math.min(100, Number(match[1]))}%`;
      else if (match[2] !== '%') target.style[key] = `${Math.min(1200, Number(match[1]))}px`;
    }
    const align = source.getAttribute('align') || source.style.textAlign;
    if (['left', 'center', 'right'].includes(align)) target.style.textAlign = align;
    const vertical = source.getAttribute('valign') || source.style.verticalAlign;
    if (['top', 'middle', 'bottom'].includes(vertical)) target.style.verticalAlign = vertical;
  }

  function webLink(raw) {
    if (!raw || raw.length > 8192) return null;
    try {
      const url = new URL(raw);
      if (!['https:', 'http:'].includes(url.protocol) || url.username || url.password) return null;
      const link = document.createElement('a');
      link.href = url.href;
      link.rel = 'noopener noreferrer';
      link.onclick = event => {
        event.preventDefault();
        void window.__TAURI__.core.invoke('open_external_link', { url: url.href }).catch(error => window.alert(String(error)));
      };
      link.onauxclick = event => event.preventDefault();
      return link;
    } catch { return null; }
  }

  function linkInspector(view, isCurrent, paintIcon) {
    const popup = document.createElement('div');
    popup.className = 'link-inspector';
    popup.setAttribute('role', 'group');
    popup.setAttribute('aria-label', 'Link destination');
    let timer, current;
    const close = () => { clearTimeout(timer); current = null; popup.remove(); };
    const defer = () => { timer = setTimeout(close, 300); };
    const retain = () => clearTimeout(timer);
    function show(event) {
      const link = event.target.closest('a[href]');
      if (!link || !isCurrent()) return;
      retain();
      if (current === link) return;
      const target = webLink(link.href);
      if (!target) return;
      current = link;
      target.textContent = target.href;
      target.dir = 'ltr';
      const copy = button('', async () => {
        try {
          await window.__TAURI__.core.invoke('draft_clipboard', { text: target.href });
          copy.textContent = 'Copied';
        } catch { copy.textContent = 'Retry'; }
      });
      paintIcon(copy, 'Copy link', 'copy');
      popup.replaceChildren(target, copy);
      view.after(popup);
      const box = link.getBoundingClientRect();
      const x = event.type === 'focusin' ? box.left : event.clientX;
      const y = event.type === 'focusin' ? box.bottom : event.clientY;
      popup.style.left = `${Math.max(6, Math.min(x - 24, innerWidth - popup.offsetWidth - 6))}px`;
      popup.style.top = `${Math.max(6, y + popup.offsetHeight + 14 < innerHeight ? y + 8 : y - popup.offsetHeight - 8)}px`;
    }
    view.addEventListener('pointerover', show);
    view.addEventListener('focusin', show);
    view.addEventListener('pointerout', defer);
    view.addEventListener('focusout', defer);
    popup.onpointerenter = popup.onfocusin = retain;
    popup.onpointerleave = popup.onfocusout = defer;
    popup.addEventListener('focusin', retain);
    popup.addEventListener('focusout', defer);
    for (const surface of [popup, view]) surface.addEventListener('keydown', event => {
      if (event.key === 'Escape') { current?.focus(); close(); }
    });
    return close;
  }

  function preview(html) {
    if (!html?.trim() || html.length > 1_000_000) return null;
    // A template does not load its resources. Copy only safe elements and text;
    // never attach the original nodes, attributes, or styles to the document.
    const template = document.createElement('template');
    template.innerHTML = html;
    const fragment = document.createDocumentFragment();
    const images = [];
    const stack = [[template.content.firstChild, fragment]];
    let visited = 0;
    while (stack.length) {
      const [node, target] = stack.pop();
      if (!node) continue;
      if (++visited > 60_000) return null;
      if (node.nextSibling) stack.push([node.nextSibling, target]);
      if (node.nodeType === Node.TEXT_NODE) {
        target.append(document.createTextNode(node.data));
      } else if (node.namespaceURI === htmlNamespace && !discard.has(node.localName)) {
        const tag = node.localName;
        if (tag === 'a') {
          const link = webLink(node.getAttribute('href'));
          if (link) target.append(link);
          if (node.firstChild) stack.push([node.firstChild, link || target]);
        } else if (tag === 'img') {
          const caption = document.createElement('span');
          const alt = node.getAttribute('alt') || '';
          caption.textContent = alt;
          target.append(caption);
          const url = httpsImage(node.getAttribute('src'));
          if (url) images.push({ caption, url, alt, source: node });
        } else if (formattedTags.has(tag)) {
          const safe = document.createElement(tag);
          if (['table', 'td', 'th'].includes(tag)) layout(node, safe);
          if (tag === 'td' || tag === 'th') {
            const background = httpsImage(node.getAttribute('background'));
            if (background) {
              const caption = document.createElement('span');
              safe.classList.add('mail-image-cell');
              safe.append(caption);
              images.push({ caption, url: background, alt: '', background: true });
            }
            for (const name of ['colspan', 'rowspan']) {
              const value = node.getAttribute(name);
              if (/^[1-9][0-9]?$/.test(value)) safe.setAttribute(name, value);
            }
          }
          target.append(safe);
          if (node.firstChild) stack.push([node.firstChild, safe]);
        } else if (node.firstChild) {
          stack.push([node.firstChild, target]);
        }
      }
    }
    return images.length || fragment.textContent.trim() ? { fragment, images } : null;
  }

  function button(text, click) {
    const control = document.createElement('button');
    control.type = 'button';
    control.textContent = text;
    control.onclick = click;
    return control;
  }

  function readableText(value) {
    const text = String(value || '').replace(/\r\n?/g, '\n');
    const result = document.createDocumentFragment();
    const urls = /(?:\[([^\]\n]{1,180})\]\s*(?=<https?:))?<?(https?:\/\/[^\s<>\[\]]+)>?|<mailto:([^\s<>]+)>/gi;
    let end = 0, count = 0;
    for (const match of text.matchAll(urls)) {
      if (++count > 500) break;
      let url;
      let trailing = '';
      if (match[2] && match[2].length <= 8192) {
        const raw = match[2].replace(/[.,;!?]+$/, '');
        trailing = match[2].slice(raw.length);
        try { url = new URL(raw); } catch { /* Keep invalid URLs as literal text. */ }
      }
      if (!match[3] && (!url || url.username || url.password)) continue;
      const before = text.slice(end, match.index);
      result.append(document.createTextNode(before));
      if (match[3]) {
        if (!before.endsWith(match[3])) result.append(document.createTextNode(match[3]));
      } else if (url.hostname === 'attachment.freshservice.com' && url.pathname === '/inline/attachment') {
        result.append(document.createTextNode('[Inline attachment]'));
      } else {
        let host = url.hostname;
        if (host === 'safelinks.protection.outlook.com' || host.endsWith('.safelinks.protection.outlook.com')) {
          try {
            const target = new URL(url.searchParams.get('url'));
            if (['https:', 'http:'].includes(target.protocol) && !target.username && !target.password) host = target.hostname;
          } catch { /* The original Safe Links URL is still used. */ }
        }
        const link = document.createElement('a');
        link.href = url.href;
        link.textContent = match[1] ? `${match[1]} (${host})` : (match[2].length > 90 ? host : url.href);
        link.title = host === url.hostname ? host : `${host} via Outlook Safe Links`;
        link.rel = 'noopener noreferrer';
        link.onclick = (event) => {
          event.preventDefault();
          void window.__TAURI__.core.invoke('open_external_link', { url: url.href }).catch(error => window.alert(String(error)));
        };
        link.onauxclick = (event) => event.preventDefault();
        result.append(link, document.createTextNode(trailing));
      }
      end = match.index + match[0].length;
    }
    result.append(document.createTextNode(text.slice(end)));
    return result;
  }

  function mount(message, body, toolbar, save, isCurrent, paintIcon, hydrate) {
    let formatted = preview(message.html_body);
    const view = document.createElement('div');
    view.className = 'message-body message-formatted';
    if (formatted) view.append(formatted.fragment);
    body.after(view);
    const hideLink = linkInspector(view, isCurrent, paintIcon);
    const noticeBox = document.createElement('div');
    noticeBox.className = 'reader-content-status';
    noticeBox.hidden = true;
    const status = document.createElement('span');
    status.setAttribute('role', 'status');
    const copy = button('', async () => {
      const text = status.textContent;
      if (!text) return;
      try {
        await window.__TAURI__.core.invoke('draft_clipboard', { text });
        if (isCurrent() && status.textContent === text) paintIcon(copy, 'Copied', 'copy');
      } catch {
        if (isCurrent() && status.textContent === text) paintIcon(copy, 'Copy failed; try again', 'copy');
      }
    });
    noticeBox.append(status, copy);
    toolbar.after(noticeBox);
    let hideNotice;
    function notify(text) {
      clearTimeout(hideNotice);
      status.textContent = text;
      noticeBox.hidden = !text;
      if (text) {
        paintIcon(copy, 'Copy notification', 'copy');
        hideNotice = setTimeout(() => { noticeBox.hidden = true; status.textContent = ''; }, 5000);
      }
    }
    const actions = document.createElement('div');
    actions.className = 'theme-actions reader-content-actions';
    toolbar.append(actions);
    let showFormatted = Boolean(formatted);
    let allow = message.allow_remote_images === true;
    let busy = false;
    let tried = Boolean(message.html_body);
    function showTextAsHtml() {
      if (formatted || view.childNodes.length) return;
      const text = document.createElement('div');
      text.className = 'message-plain message-body';
      text.append(readableText(message.body));
      view.append(text);
    }
    async function ensureFormatted() {
      if (formatted) return true;
      if (!hydrate || tried) return false;
      const html = await hydrate();
      if (!isCurrent()) return false;
      tried = true;
      message.html_body = html;
      formatted = preview(html);
      if (formatted) view.replaceChildren(formatted.fragment);
      return Boolean(formatted);
    }
    async function change(remoteRequested) {
      if (busy) return;
      busy = true;
      paint(formatted ? 'Saving image preference...' : 'Loading formatted email from Outlook...');
      let notice;
      try {
        if (!await ensureFormatted()) {
          if (!remoteRequested) { showTextAsHtml(); showFormatted = true; }
          notice = remoteRequested ? 'No supported remote images are available for this message.' : 'Original HTML unavailable. Showing a formatted copy of the text.';
        }
        else if (remoteRequested) {
          showFormatted = true;
          if (!formatted.images.length) notice = 'This message has no supported remote images.';
          else { await save(!allow); allow = !allow; }
        } else showFormatted = !showFormatted;
      } catch (error) {
        if (!remoteRequested && isCurrent() && !formatted) { showTextAsHtml(); showFormatted = true; }
        notice = typeof error === 'string' ? error : 'Could not update this preview. Try again.';
      } finally {
        busy = false;
        if (isCurrent()) paint(notice);
      }
    }
    const format = button('', () => {
      if (formatted || showFormatted) { showFormatted = !showFormatted; paint(); }
      else void change(false);
    });
    const remote = button('', () => void change(true));
    remote.setAttribute('aria-describedby', 'reader-image-notice');
    status.id = 'reader-image-notice';
    actions.append(format, remote);

    function paint(notice) {
      paintIcon(format, showFormatted ? 'Show plain text' : 'Show formatted email', showFormatted ? 'text' : 'formatted');
      format.disabled = busy;
      paintIcon(remote, allow ? 'Block remote content' : 'Load remote content', allow ? 'block' : 'images');
      remote.disabled = busy;
      hideLink();
      body.hidden = showFormatted;
      view.hidden = !showFormatted;
      notify(notice ?? (!formatted?.images.length ? '' : allow
        ? 'Remote images allowed for this email.'
        : 'Remote images blocked. Loading them may tell the sender you opened this email.'));
      if (!allow && !remote.disabled) remote.title = 'Load remote content (may notify the sender)';
      for (const item of formatted?.images || []) {
        if (showFormatted && allow && !item.image) {
          const image = document.createElement('img');
          image.alt = item.alt;
          if (item.background) image.className = 'mail-cell-background';
          else layout(item.source, image);
          image.referrerPolicy = 'no-referrer';
          image.src = item.url;
          item.caption.replaceWith(image);
          item.image = image;
        } else if ((!showFormatted || !allow) && item.image) {
          item.image.removeAttribute('src');
          item.image.replaceWith(item.caption);
          item.image = null;
        }
      }
    }
    paint();
  }
  return { mount, readableText };
})();
