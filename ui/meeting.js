'use strict';
window.InkwellMeeting = (() => {
  const invoke = (command, payload) => window.__TAURI__.core.invoke(command, payload);
  const node = (tag, text, style) => {
    const result = document.createElement(tag);
    if (text != null) result.textContent = text;
    if (style) result.className = style;
    return result;
  };
  function safeUrl(text) {
    if (!text || text.length > 8192) return null;
    try {
      const url = new URL(text);
      return ['https:', 'http:'].includes(url.protocol) && !url.username && !url.password ? url : null;
    } catch { return null; }
  }
  function links(text) {
    return [...String(text || '').matchAll(/https?:\/\/[^\s<>"']+/gi)].slice(0, 250).map((match) => {
      let label = match[0].replace(/[.,;!?]+$/, '');
      while (label.endsWith(')') && label.split(')').length > label.split('(').length) label = label.slice(0, -1);
      return { label, index: match.index, url: safeUrl(label) };
    }).filter(({ url }) => url);
  }
  function anchor(url, label) {
    const link = node('a', label || url.href);
    link.href = url.href;
    link.rel = 'noopener noreferrer';
    link.addEventListener('click', (event) => {
      event.preventDefault();
      if (event.button !== 0) return;
      void invoke('open_external_link', { url: url.href }).catch(error => window.alert(String(error)));
    });
    link.addEventListener('auxclick', (event) => event.preventDefault());
    return link;
  }
  function linkify(value) {
    const text = String(value || '');
    const fragment = document.createDocumentFragment();
    let from = 0;
    for (const { index, label, url } of links(text)) {
      fragment.append(document.createTextNode(text.slice(from, index)), anchor(url, label));
      from = index + label.length;
    }
    fragment.append(document.createTextNode(text.slice(from)));
    return fragment;
  }
  function provider(url) {
    if (url.protocol !== 'https:') return null;
    const host = url.hostname.toLowerCase();
    if ((host === 'zoom.us' || host.endsWith('.zoom.us') || host === 'zoomgov.com' || host.endsWith('.zoomgov.com')) && /^\/(?:j|my|s|wc)\//.test(url.pathname)) return 'Zoom';
    if (['teams.microsoft.com', 'teams.live.com', 'teams.cloud.microsoft'].includes(host) && /^\/(?:l\/meetup-join|meet|v2)\//.test(url.pathname)) return 'Microsoft Teams';
    if (host === 'meet.google.com' && /^\/[a-z]{3}-[a-z]{4}-[a-z]{3}(?:\/|$)/.test(url.pathname)) return 'Google Meet';
    if ((host === 'webex.com' || host.endsWith('.webex.com')) && /^\/(?:meet|join|webappng|wbxmjs)\b/.test(url.pathname)) return 'Webex';
    return null;
  }
  function detect(...parts) {
    const text = parts.filter(Boolean).join('\n').slice(0, 1_000_000);
    const labeled = (pattern) => text.match(pattern)?.[1]?.trim();
    const relevant = [...new Map(links(text).filter(({ url }) => provider(url)).map(({ url }) => [url.href, url])).values()];
    return relevant.map((url) => {
      const name = provider(url);
      const explicitId = labeled(/(?:^|\n)[ \t]*(?:meeting[ \t]*(?:id|number|code)|conference id)[ \t]*:[ \t]*([a-z0-9][a-z0-9 .-]{0,47})/i);
      const passcode = labeled(/(?:^|\n)[ \t]*(?:passcode|meeting password|password|meeting pin)[ \t]*:[ \t]*([a-z0-9+!_.#@*=-]{1,48})/i);
      const id = explicitId || (name === 'Google Meet' ? url.pathname.split('/')[1] : name === 'Zoom' ? url.pathname.match(/\/(?:j|s)\/(\d+)/)?.[1] : undefined);
      return { name, url, id, passcode };
    });
  }
  const copy = (text) => invoke('draft_clipboard', { text: String(text || '') });
  function renderDetails(container, ...parts) {
    const meetings = detect(...parts);
    if (!meetings.length) return null;
    const section = node('section', null, 'meeting-details');
    section.setAttribute('aria-label', 'Meeting details');
    for (const data of meetings.slice(0, 8)) {
      section.append(node('h4', data.name + ' meeting'));
      for (const [label, value] of [['Meeting URL', data.url.href], ['Meeting ID', data.id], ['Passcode', data.passcode]]) {
        if (!value) continue;
        const row = node('div', null, 'meeting-detail-row');
        const button = node('button', null, 'meeting-copy');
        button.type = 'button';
        button.title = `Copy ${label}`;
        button.setAttribute('aria-label', button.title);
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        svg.setAttribute('viewBox', '0 0 24 24');
        svg.setAttribute('aria-hidden', 'true');
        const path = document.createElementNS(svg.namespaceURI, 'path');
        path.setAttribute('d', 'M8 8h12v12H8zM16 8V4H4v12h4');
        svg.append(path);
        button.append(svg);
        const feedback = node('span', '', 'meeting-copy-feedback');
        feedback.setAttribute('role', 'status');
        button.onclick = async () => {
          try { await copy(value); feedback.textContent = 'Copied'; }
          catch { feedback.textContent = 'Could not copy'; }
        };
        row.append(node('strong', label), label === 'Meeting URL' ? anchor(data.url, 'Join meeting') : node('span', value), button, feedback);
        section.append(row);
      }
    }
    container.append(section);
    return section;
  }
  function renderEmail(container, message) {
    const urls = [];
    if (message.html_body) {
      const template = document.createElement('template');
      template.innerHTML = message.html_body;
      for (const link of [...template.content.querySelectorAll('a[href]')].slice(0, 250)) {
        const url = safeUrl(link.getAttribute('href'));
        if (url && provider(url)) urls.push(url.href);
      }
    }
    return renderDetails(container, message.body, urls.join('\n'));
  }
  return { copy, detect, linkify, renderDetails, renderEmail };
})();
