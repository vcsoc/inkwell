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

  function preview(html) {
    if (!html?.trim() || html.length > 500_000) return null;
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
      if (++visited > 20_000) return null;
      if (node.nextSibling) stack.push([node.nextSibling, target]);
      if (node.nodeType === Node.TEXT_NODE) {
        target.append(document.createTextNode(node.data));
      } else if (node.namespaceURI === htmlNamespace && !discard.has(node.localName)) {
        const tag = node.localName;
        if (tag === 'img') {
          const caption = document.createElement('span');
          const alt = node.getAttribute('alt') || '';
          caption.textContent = alt;
          target.append(caption);
          const url = httpsImage(node.getAttribute('src'));
          if (url) images.push({ caption, url, alt });
        } else if (formattedTags.has(tag)) {
          const safe = document.createElement(tag);
          if (tag === 'td' || tag === 'th') {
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

  function mount(message, body, toolbar, save, isCurrent, paintIcon) {
    const formatted = preview(message.html_body);
    if (!formatted) return;
    const view = document.createElement('div');
    view.className = 'message-body message-formatted';
    view.append(formatted.fragment);
    body.after(view);
    const status = document.createElement('p');
    status.className = 'metadata reader-content-status';
    status.setAttribute('role', 'status');
    toolbar.after(status);
    const actions = document.createElement('div');
    actions.className = 'theme-actions reader-content-actions';
    toolbar.append(actions);
    let showFormatted = true;
    let allow = message.allow_remote_images === true;
    let busy = false;
    const format = button('', () => { showFormatted = !showFormatted; paint(); });
    const remote = button('', async () => {
      if (busy) return;
      busy = true;
      paint('Saving image preference...');
      try {
        await save(!allow);
        if (!isCurrent()) return;
        allow = !allow;
        busy = false;
        paint();
      } catch (error) {
        if (!isCurrent()) return;
        busy = false;
        paint(typeof error === 'string' ? error : 'Could not save the image preference. Try again.');
      }
    });
    remote.setAttribute('aria-describedby', 'reader-image-notice');
    status.id = 'reader-image-notice';
    actions.append(format, remote);

    function paint(notice) {
      paintIcon(format, showFormatted ? 'Show plain text' : 'Show formatted email', showFormatted ? 'text' : 'formatted');
      format.disabled = remote.disabled = busy;
      paintIcon(remote, allow ? 'Block remote content' : 'Load remote content', allow ? 'block' : 'images');
      remote.hidden = !showFormatted || !formatted.images.length;
      body.hidden = showFormatted;
      view.hidden = !showFormatted;
      status.textContent = notice ?? (remote.hidden ? '' : allow
        ? 'Remote images allowed for this email.'
        : 'Remote images blocked. Loading them may tell the sender you opened this email.');
      for (const item of formatted.images) {
        if (showFormatted && allow && !item.image) {
          const image = document.createElement('img');
          image.alt = item.alt;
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
  return { mount };
})();
