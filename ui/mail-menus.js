(() => {
  const favoriteKey = 'inkwell-mail-favorites-v1';
  const unavailable = 'This action is not available for this item.';
  const providerUnsupported = 'This mailbox does not support synchronizing this action from Inkwell.';
  const icons = {
    read: 'M3 6h18v12H3zM3 7l9 7 9-7',
    reply: 'm9 6-5 5 5 5v-3h4c4 0 6 2 7 5v-4a5 5 0 0 0-5-5H9z',
    archive: 'M3 4h18v4H3zM5 8v12h14V8m-9 4h4',
    junk: 'M12 3c1 4-3 5-3 9-2 0-2-2-2-2a7 7 0 1 0 11 2c-1 2-2 2-2 2 1-5-2-9-4-11z',
    delete: 'M4 6h16M9 6V3h6v3m3 0-1 15H7L6 6m4 4v7m4-7v7',
    arrow: 'm9 5 7 7-7 7',
    check: 'm5 12 4 4L19 6',
  };
  const node = (tag, text, className) => {
    const el = document.createElement(tag);
    if (text != null) el.textContent = text;
    if (className) el.className = className;
    return el;
  };
  const svg = (name) => {
    const el = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    el.setAttribute('viewBox', '0 0 24 24');
    el.setAttribute('aria-hidden', 'true');
    const path = document.createElementNS(el.namespaceURI, 'path');
    path.setAttribute('d', icons[name]);
    el.append(path);
    return el;
  };
  const action = (label, run, fallback = unavailable, extra = {}) => ({ label, run, fallback, ...extra });
  const submenu = (label, children, fallback = unavailable) => ({
    label, children: Array.isArray(children) ? children.filter((item) => item?.label) : [], arrow: true, fallback,
    run: typeof children === 'string' ? children : undefined,
  });
  const disabledReason = (item) => {
    if (item.children?.length || typeof item.run === 'function') return '';
    return typeof item.run === 'string' && item.run ? item.run : item.fallback || unavailable;
  };
  const button = (label) => {
    const el = node('button', label);
    el.type = 'button';
    return el;
  };

  function destinationMenu(label, items) {
    // Older callers supply provider paths without explicit folder records.
    if (Array.isArray(items) && items.some((item) => !item?.folder && item?.label?.includes('/'))) {
      items = items.map((item, index) => item?.label && !item.folder
        ? { ...item, folder: { key: `path-${index}`, label: item.label } } : item);
    }
    return submenu(label, items, providerUnsupported);
  }
  const isFolderTree = (items) => items?.length && items.every((item) => item.folder);
  function destinationTree(items) {
    const byKey = new Map(items.map(({ folder }) => [folder.key, folder]));
    const roots = new Map();
    for (const item of items) {
      const { folder } = item;
      const account = folder.account || '';
      const seen = new Set();
      const parts = [];
      // Local folders reference parents; provider labels can include the entire path.
      for (let current = folder; current && !seen.has(current.key); current = byKey.get(current.parent)) {
        if ((current.account || '') !== account) break;
        seen.add(current.key);
        const segments = current.label.split('/').map((part) => part.trim()).filter(Boolean);
        parts.unshift(...(segments.length ? segments : [current.label]));
        if (segments.length > 1 && account && !current.key.startsWith('local-')) break;
      }
      let siblings = roots;
      let branch;
      for (const label of parts) {
        const key = JSON.stringify([account, label]);
        if (!siblings.has(key)) siblings.set(key, { label, items: [], children: new Map() });
        branch = siblings.get(key);
        siblings = branch.children;
      }
      branch.items.push(item);
    }
    return roots;
  }

  function properties(folder) {
    const dialog = node('dialog', null, 'mail-folder-properties');
    const heading = node('h2', 'Folder Properties');
    dialog.setAttribute('aria-label', heading.textContent);
    const fields = node('dl');
    const source = String(folder.key).startsWith('local-') ? 'Local folder' : 'Workspace folder';
    for (const [label, value] of [
      ['Name', folder.label], ['Account', folder.account || source], ['Unread messages', folder.unread], ['Role', folder.role],
    ]) {
      if (value == null || value === '') continue;
      fields.append(node('dt', label), node('dd', value));
    }
    const close = button('Close');
    close.onclick = () => dialog.close();
    dialog.addEventListener('close', () => dialog.remove(), { once: true });
    dialog.append(heading, fields, close);
    document.body.append(dialog);
    dialog.showModal();
  }

  function create({ onError = (error) => window.alert(error?.message || String(error)), onFavoritesChange = () => {} } = {}) {
    let favorites = new Set();
    try {
      const saved = JSON.parse(localStorage.getItem(favoriteKey) || '[]');
      if (Array.isArray(saved)) favorites = new Set(saved.filter((key) => typeof key === 'string'));
    } catch { /* Keep favorites usable for this session if storage is unavailable. */ }
    const isFavorite = (key) => favorites.has(key);
    const toggleFavorite = (key) => {
      if (favorites.has(key)) favorites.delete(key);
      else favorites.add(key);
      try { localStorage.setItem(favoriteKey, JSON.stringify([...favorites])); } catch { /* Session-only preference. */ }
      onFavoritesChange();
    };
    const panels = [];
    let origin;
    let hoverTimer;

    function cancelHover() { clearTimeout(hoverTimer); }
    function removePanels(first) {
      cancelHover();
      while (panels.length > first) {
        const panel = panels.pop();
        panel.opener?.setAttribute('aria-expanded', 'false');
        panel.surface.remove();
      }
    }
    function close(restoreFocus = false) {
      const previous = origin;
      removePanels(0);
      previous?.classList.remove('mail-menu-target');
      origin = null;
      if (restoreFocus && previous?.isConnected) previous.focus({ preventScroll: true });
    }
    function place(panel, x, y, from = null) {
      const gap = 5;
      const { offsetWidth: width, offsetHeight: height } = panel.surface;
      const opener = from?.getBoundingClientRect();
      if (opener && x + width + gap > window.innerWidth) x = opener.left - width + 2;
      panel.surface.style.left = `${Math.max(gap, Math.min(x, window.innerWidth - width - gap))}px`;
      panel.surface.style.top = `${Math.max(gap, Math.min(y, window.innerHeight - height - gap))}px`;
    }
    function showChild(panel, entry, focus) {
      const index = panels.indexOf(panel);
      if (index < 0) return;
      let child = panels[index + 1];
      if (child?.opener !== entry.el) {
        removePanels(index + 1);
        const rect = entry.el.getBoundingClientRect();
        child = showPanel(entry.item.label, [entry.item.children], rect.right - 2, rect.top - 4, entry.el);
        entry.el.setAttribute('aria-expanded', 'true');
      }
      if (focus) focusEntry(child, 0);
    }
    function focusEntry(panel, index) {
      const count = panel.entries.length;
      if (!count) return;
      panel.entries[(index + count) % count].el.focus();
    }
    function showTree(panel, items, x, y) {
      const { surface, opener } = panel;
      surface.classList.add('mail-destination-tree');
      surface.setAttribute('role', 'tree');
      const roots = destinationTree(items);
      function render() {
        const rows = document.createDocumentFragment();
        panel.entries = [];
        function append(branches, parent, level) {
          for (const branch of branches.values()) {
            const { label, children } = branch;
            const records = branch.items.length ? branch.items : [null];
            for (const [index, record] of records.entries()) {
              const el = button(null);
              el.className = 'mail-menu-action';
              el.tabIndex = -1;
              el.setAttribute('role', 'treeitem');
              el.setAttribute('aria-level', level);
              el.style.paddingInlineStart = Math.min(level - 1, 7) * 14 + 'px';
              const item = record ? { ...record, label } : { label };
              const reason = record ? disabledReason(item) : '';
              const entry = { el, item, reason, parent };
              panel.entries.push(entry);
              const toggle = node('span', null, 'mail-tree-toggle');
              if (!index && children.size) {
                entry.expanded = !!branch.open;
                el.setAttribute('aria-expanded', entry.expanded);
                toggle.append(svg('arrow'));
                entry.toggle = () => {
                  const position = panel.entries.indexOf(entry);
                  branch.open = !branch.open;
                  render();
                  focusEntry(panel, position);
                };
              }
              if (reason) {
                el.setAttribute('aria-disabled', 'true');
                el.setAttribute('aria-description', reason);
              }
              el.title = [record?.folder.account, record?.label || label, reason].filter(Boolean).join(': ');
              el.append(toggle, node('span', label, 'mail-tree-label'));
              el.onclick = (event) => {
                if (entry.toggle && toggle.contains(event.target)) entry.toggle();
                else void activate(panel, entry);
              };
              rows.append(el);
              if (entry.expanded) append(children, entry, level + 1);
            }
          }
        }
        append(roots, null, 1);
        surface.replaceChildren(rows);
        place(panel, x, y, opener);
      }
      document.body.append(surface);
      render();
    }
    async function activate(panel, entry) {
      if (entry.toggle && !entry.item.folder) return entry.toggle();
      if (entry.reason) return;
      if (entry.item.children?.length) {
        showChild(panel, entry, true);
        return;
      }
      close(true);
      try { await entry.item.run(); } catch (error) { onError(error); }
    }
    function showPanel(label, groups, x, y, opener = null) {
      const surface = node('div', null, 'mail-context-menu');
      surface.setAttribute('role', 'menu');
      surface.setAttribute('aria-label', label);
      const panel = { surface, entries: [], opener };
      panels.push(panel);
      surface.addEventListener('pointerleave', cancelHover);
      surface.addEventListener('contextmenu', (event) => event.preventDefault());
      if (opener && isFolderTree(groups[0])) {
        showTree(panel, groups[0], x, y);
        return panel;
      }
      const explanation = node('div', null, 'mail-menu-explanation');
      const initialReason = groups.flat().map(disabledReason).find(Boolean) || '';
      const explain = (entry) => { explanation.textContent = entry.reason || initialReason; };
      for (const group of groups.filter((items) => items.length)) {
        if (surface.children.length) {
          const line = node('div', null, 'mail-menu-divider');
          line.setAttribute('role', 'separator');
          surface.append(line);
        }
        const shortcuts = group.every((item) => item.icon);
        const section = node('div', null, shortcuts ? 'mail-menu-shortcuts' : 'mail-menu-group');
        section.setAttribute('role', 'group');
        if (shortcuts) section.setAttribute('aria-label', 'Quick actions');
        for (const item of group) {
          const el = button(item.icon ? null : item.label);
          el.className = 'mail-menu-action';
          const entry = { el, item, reason: disabledReason(item) };
          panel.entries.push(entry);
          el.tabIndex = -1;
          el.setAttribute('role', item.checked == null ? 'menuitem' : 'menuitemcheckbox');
          if (item.checked != null) el.setAttribute('aria-checked', String(item.checked));
          if (item.icon) {
            el.setAttribute('aria-label', item.label);
            el.append(svg(item.icon));
            if (item.icon === 'junk' && item.label === 'Mark as not junk') el.classList.add('junk-active');
          }
          if (item.checked) el.append(svg('check'));
          if (item.arrow) el.append(svg('arrow'));
          if (item.children?.length) {
            el.setAttribute('aria-haspopup', isFolderTree(item.children) ? 'tree' : 'menu');
            el.setAttribute('aria-expanded', 'false');
          }
          if (entry.reason) {
            el.setAttribute('aria-disabled', 'true');
            el.setAttribute('aria-description', entry.reason);
          }
          if (item.icon || entry.reason) el.title = [item.icon && item.label, entry.reason].filter(Boolean).join(': ');
          el.addEventListener('focus', () => {
            explain(entry);
            const depth = panels.indexOf(panel);
            if (panels[depth + 1]?.opener !== el) removePanels(depth + 1);
          });
          el.addEventListener('pointerenter', (event) => {
            if (event.pointerType === 'touch') return;
            cancelHover();
            explain(entry);
            const depth = panels.indexOf(panel);
            const child = panels[depth + 1];
            if (child?.opener === el) return;
            hoverTimer = setTimeout(() => {
              if (panels.includes(panel)) {
                // If a keyboard-focused submenu is still open, transfer focus before replacing it.
                if (panels.slice(depth + 1).some(({ surface: popup }) => popup.contains(document.activeElement))) {
                  el.focus({ preventScroll: true });
                }
                removePanels(depth + 1);
                if (item.children?.length) showChild(panel, entry, false);
              }
            }, 180);
          });
          el.addEventListener('click', () => void activate(panel, entry));
          section.append(el);
        }
        surface.append(section);
      }
      if (initialReason) {
        explanation.textContent = initialReason;
        surface.append(explanation);
      }
      document.body.append(surface);
      place(panel, x, y, opener);
      return panel;
    }

    document.addEventListener('keydown', (event) => {
      if (!panels.length) return;
      const panel = panels.find(({ surface }) => surface.contains(event.target)) || panels.at(-1);
      const index = panel.entries.findIndex(({ el }) => el === event.target);
      const active = panel.entries[index];
      const depth = panels.indexOf(panel);
      const previous = () => {
        removePanels(depth);
        panel.opener?.focus({ preventScroll: true });
      };
      const shortcutRow = active?.item.icon;
      const quickCount = panel.entries.filter(({ item }) => item.icon).length;
      switch (event.key) {
        case 'Escape': if (depth) previous(); else close(true); break;
        case 'Tab': close(true); return;
        case 'ArrowDown': focusEntry(panel, shortcutRow ? quickCount : index + 1); break;
        case 'ArrowUp': focusEntry(panel, shortcutRow ? panel.entries.length - 1 : index - 1); break;
        case 'Home': focusEntry(panel, 0); break;
        case 'End': focusEntry(panel, panel.entries.length - 1); break;
        case 'ArrowRight':
          if (shortcutRow) focusEntry(panel, (index + 1) % quickCount);
          else if (active?.expanded) focusEntry(panel, index + 1);
          else if (active?.toggle) active.toggle();
          else if (active?.item.children?.length) showChild(panel, active, true);
          break;
        case 'ArrowLeft':
          if (shortcutRow) focusEntry(panel, (index + quickCount - 1) % quickCount);
          else if (active?.expanded) active.toggle();
          else if (active?.parent) active.parent.el.focus();
          else if (depth) previous();
          break;
        case 'Enter': case ' ': if (active) void activate(panel, active); break;
        default: {
          if (event.key.length !== 1 || event.altKey || event.ctrlKey || event.metaKey) return;
          for (let step = 1; step <= panel.entries.length; step++) {
            const candidate = (index + step) % panel.entries.length;
            if (panel.entries[candidate].item.label.toLowerCase().startsWith(event.key.toLowerCase())) {
              focusEntry(panel, candidate);
              break;
            }
          }
        }
      }
      event.preventDefault();
      event.stopPropagation();
    }, true);
    document.addEventListener('pointerdown', (event) => {
      if (!panels.some(({ surface }) => surface.contains(event.target))) close();
    }, true);
    document.addEventListener('focusin', (event) => {
      if (panels.length && !panels.some(({ surface }) => surface.contains(event.target))) close();
    });
    document.addEventListener('scroll', (event) => {
      if (!panels.some(({ surface }) => surface.contains(event.target))) close(true);
    }, true);
    window.addEventListener('resize', () => close(true));
    window.addEventListener('blur', () => close());

    function bind(anchor, label, groups) {
      const show = (event, keyboard) => {
        event.preventDefault();
        event.stopPropagation();
        close();
        const rect = anchor.getBoundingClientRect();
        const atAnchor = keyboard || !Number.isFinite(event.clientX) || !Number.isFinite(event.clientY)
          || (event.clientX === 0 && event.clientY === 0);
        origin = anchor;
        anchor.classList.add('mail-menu-target');
        const panel = showPanel(label, groups(), atAnchor ? rect.left + 6 : event.clientX, atAnchor ? rect.bottom : event.clientY);
        focusEntry(panel, 0);
      };
      anchor.setAttribute('aria-haspopup', 'menu');
      anchor.addEventListener('contextmenu', (event) => show(event, false));
      anchor.addEventListener('keydown', (event) => {
        if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) show(event, true);
      });
    }
    const resolve = (actions) => (typeof actions === 'function' ? actions() : actions) || {};
    function bindFolder(anchor, folder, actions) {
      bind(anchor, 'Folder actions', () => {
        const a = resolve(actions);
        return [
          [action('Open in New Tab', a.openTab), action('Open in New Window', a.openWindow, 'Separate Inkwell windows are not available.'), action('Search Messages...', a.search)],
          [action('New Subfolder...', a.newSubfolder, providerUnsupported), action('Delete', a.delete, providerUnsupported), action('Rename', a.rename, providerUnsupported)],
          [destinationMenu('Move To', a.move), destinationMenu('Copy To', a.copy)],
          [action('Compact Folder', a.compact, 'Inkwell does not compact provider folders.'), action('Run rules now', a.runRules), action('Mark all as read', a.markRead, providerUnsupported)],
          [action('Favorite Folder', () => toggleFavorite(folder.key), undefined, { checked: isFavorite(folder.key) }), action('Properties', () => properties(folder))],
        ];
      });
    }
    function bindMessage(anchor, message, actions) {
      bind(anchor, 'Message actions', () => {
        const a = resolve(actions);
        const category = a.changeCategory ? [action('Change category', a.changeCategory)] : [];
        if (a.bulk) return [a.bulk, category];
        const again = a.moveAgain && typeof a.moveAgain === 'object' ? a.moveAgain : null;
        const quick = (label, handler, fallback, icon) => action(label, handler, fallback, { icon });
        const mark = [action('As Read', a.markRead, providerUnsupported), action('As Unread', a.markUnread, providerUnsupported),
          action(message.starred ? 'Remove Star' : 'Add Star', a.star, providerUnsupported), action(message.in_junk ? 'As Not Junk' : 'As Junk', a.junk, providerUnsupported)];
        return [
          [quick(message.unread ? 'Mark as Read' : 'Mark as Unread', message.unread ? a.markRead : a.markUnread, providerUnsupported, 'read'),
            quick('Reply', a.reply, unavailable, 'reply'), quick('Archive', a.archive, providerUnsupported, 'archive'),
            quick(message.in_junk ? 'Mark as not junk' : 'Mark as Junk', a.junk, providerUnsupported, 'junk'), quick('Delete', a.delete, providerUnsupported, 'delete')],
          [submenu('Open', [action('Open Message', a.open), action('Open in New Tab', a.openTab), action('Open in New Window', a.openWindow, 'Separate Inkwell windows are not available.')]),
            submenu('Reply', [action('Reply to Sender', a.reply), action('Reply All', a.replyAll, 'The original recipient list is not available.')]),
            submenu('Forward and Redirect', [action('Forward', a.forward), action('Redirect', a.redirect, 'Inkwell cannot redirect mail through the provider.')]),
            action('Edit As New Message', a.editAsNew), action('Find all from sender', a.findSender, 'No valid sender address is available.'), action('Create rule', a.createRule, 'No valid sender address is available.'), action('Add to contacts', a.addContact, 'No valid sender address is available.')],
          [action(again?.label ? `Move to "${again.label}" Again` : 'Move to Last Folder Again', again?.run || a.moveAgain, 'No previous move destination is available for this message.'),
            destinationMenu('Move To', a.move), destinationMenu('Copy To', a.copy), submenu('Tag', a.tag, providerUnsupported),
            submenu('Mark', mark), submenu('Organize', a.organize, 'No organization actions are available.')],
          [...category, action('Unsubscribe', a.unsubscribe), action('Save As...', a.saveAs), action('Print...', a.print)],
        ];
      });
    }
    return { bindFolder, bindMessage, isFavorite, close };
  }

  window.InkwellMailMenus = { create };
})();
