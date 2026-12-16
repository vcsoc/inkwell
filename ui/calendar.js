'use strict';
window.InkwellCalendar = (() => {
  const invoke = (name, args) => window.__TAURI__.core.invoke(name, args);
  const monthLabel = new Intl.DateTimeFormat(undefined, { month: 'long', year: 'numeric' });
  const dayLabel = new Intl.DateTimeFormat(undefined, { dateStyle: 'full' });
  const timeLabel = new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' });
  const pad = (value) => String(value).padStart(2, '0');
  const dateKey = (date) => `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
  const shift = (date, days) => new Date(date.getFullYear(), date.getMonth(), date.getDate() + days);
  const parse = (value, allDay = false) => new Date(allDay || /^\d{4}-\d{2}-\d{2}$/.test(value) ? `${value.slice(0, 10)}T00:00:00` : value);
  function node(tag, text, className) {
    const el = document.createElement(tag);
    if (text != null) el.textContent = text;
    if (className) el.className = className;
    return el;
  }
  function button(label, handler, style) {
    const el = node('button', label, style); el.type = 'button'; el.onclick = handler; return el;
  }
  const shortDate = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
  const weekdays = new Intl.DateTimeFormat(undefined, { weekday: 'short' });
  const startOfWeek = (date) => shift(date, -date.getDay());
  const agendaDays = 30;
  const minutesPerDay = 24 * 60;
  const wallMinute = (date) => date.getHours() * 60 + date.getMinutes() + date.getSeconds() / 60;
  const percentOfDay = (minutes) => `${minutes / minutesPerDay * 100}%`;

  const colorValue = (value) => typeof value === 'string' && /^#[\da-f]{6}$/i.test(value) ? value.toLowerCase() : null;
  const localCalendar = { id: 'local', name: 'Personal / local', visible_by_default: true };
  const calendarPalette = ['#397ce2', '#b64587', '#278675', '#c46720', '#755dcd', '#bc4149', '#257da0', '#748427', '#856147', '#8b52a1'];
  const visibilityKey = 'inkwell.calendar.visibility';
  const viewIcons = {
    Month: 'M4 5h16v16H4zM8 3v4m8-4v4M4 10h16m-11 0v11m6-11v11M4 15h16',
    Week: 'M4 5h16v16H4zM8 3v4m8-4v4M4 10h16m-11 0v11m6-11v11',
    Day: 'M4 5h16v16H4zM8 3v4m8-4v4M4 10h16m-12 5h8',
    Agenda: 'M8 5h12M8 12h12M8 19h12M4 5h.01M4 12h.01M4 19h.01',
  };
  function icon(path) {
    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('aria-hidden', 'true');
    const shape = document.createElementNS(ns, 'path');
    shape.setAttribute('d', path);
    svg.append(shape);
    return svg;
  }
  function calendarVisibility() {
    try {
      return new Map(Object.entries(JSON.parse(localStorage.getItem(visibilityKey) || '{}'))
        .filter(([, value]) => typeof value === 'boolean'));
    } catch { return new Map(); }
  }
  const isSeries = (event) => event.series_start != null || Boolean(event.recurrence?.frequency && event.recurrence.frequency !== 'none');
  const canonicalEvent = (event) => ({ ...event, start: event.series_start ?? event.start, end: event.series_end ?? event.end });
  const readOnlyReason = (event) => event.edit_reason || event.read_only_reason || event.editReason || 'This event is read-only.';
  let eventClipboard;

  function eventColor(el, event) {
    const custom = colorValue(event.color);
    el.classList.toggle('calendar-colored', Boolean(event.calendarColor || custom));
    el.style.setProperty('--calendar-source-color', event.calendarColor || custom || '');
    el.style.setProperty('--calendar-custom-color', custom || '');
  }

  function linkedText(text, style) {
    const el = node('p', null, style);
    const meeting = window.InkwellMeeting;
    if (meeting?.linkify) el.append(meeting.linkify(text));
    else el.textContent = text;
    return el;
  }

  function timedBlocks(day, entries) {
    const midnight = parse(dateKey(day)), tomorrow = shift(midnight, 1);
    const blocks = entries.filter((event) => !event.all_day).map((event) => {
      const start = event.startDate <= midnight ? 0 : wallMinute(event.startDate);
      let end = event.endDate >= tomorrow ? minutesPerDay : wallMinute(event.endDate);
      // A fall-back clock change can put the wall-clock end before the start.
      if (end <= start) end = Math.min(minutesPerDay, start + (event.endDate - event.startDate) / 60000);
      return { event, start, end };
    }).sort((a, b) => a.start - b.start || b.end - a.end);
    let group = [], lanes = [], groupEnd = 0;
    function finishGroup() {
      for (const block of group) block.lanes = lanes.length;
      group = []; lanes = []; groupEnd = 0;
    }
    for (const block of blocks) {
      if (block.start >= groupEnd) finishGroup();
      const free = lanes.findIndex((end) => end <= block.start);
      block.lane = free === -1 ? lanes.length : free;
      lanes[block.lane] = block.end;
      groupEnd = Math.max(groupEnd, block.end);
      group.push(block);
    }
    finishGroup();
    return blocks;
  }
  function mount(root, date) {
    const requested = date ? parse(date, true) : null;
    let selected = requested && Number.isFinite(+requested) ? requested : new Date();
    let ticket = 0, view = requested && Number.isFinite(+requested) ? 'Day' : 'Month', records = [];
    const month = () => new Date(selected.getFullYear(), selected.getMonth(), 1);
    const newEvent = () => edit(null, selected, load);
    const workspace = node('section', null, 'calendar-workspace');
    workspace.setAttribute('aria-labelledby', 'calendar-period');
    const bar = node('div', null, 'calendar-toolbar');
    const navigation = node('div', null, 'calendar-controls');
    const options = node('div', null, 'calendar-controls');
    const title = node('h2', null, 'calendar-period'); title.id = 'calendar-period';
    const surface = node('div', null, 'calendar-surface');
    surface.setAttribute('role', 'region');
    surface.setAttribute('aria-labelledby', title.id);
    surface.tabIndex = 0;
    const details = node('dialog', null, 'calendar-details');
    details.setAttribute('aria-labelledby', 'calendar-details-title');
    const status = node('p', null, 'calendar-status'); status.setAttribute('role', 'status');
    const previous = button('\u2039', () => move(-1), 'calendar-arrow');
    const next = button('\u203a', () => move(1), 'calendar-arrow');
    const timelineScroll = new Map();
    const contextTargets = new WeakMap();
    const deleting = new Set();
    const menu = node('div', null, 'calendar-context');
    menu.setAttribute('role', 'menu');
    menu.setAttribute('aria-label', 'Calendar actions');
    const preview = node('div', null, 'calendar-event-preview');
    preview.id = 'calendar-event-preview';
    preview.setAttribute('role', 'tooltip');
    let menuAnchor, menuListeners, previewAnchor, previewTimer, draggingMonth, pendingMonthDraw;
    let moving = false;
    const picker = node('input'); picker.type = 'date'; picker.setAttribute('aria-label', 'Go to date');
    picker.onchange = () => { if (picker.value) { selected = parse(picker.value); void load(); } };
    const viewButtons = node('div', null, 'calendar-view-buttons');
    viewButtons.setAttribute('role', 'group');
    viewButtons.setAttribute('aria-label', 'Calendar view');
    for (const [name, path] of Object.entries(viewIcons)) {
      const control = button(null, () => { if (view !== name) { view = name; void load(); } });
      control.dataset.view = name;
      control.title = name;
      control.setAttribute('aria-label', name);
      control.append(icon(path));
      viewButtons.append(control);
    }
    const visibility = calendarVisibility();
    const calendars = new Map();
    const calendarList = node('div', null, 'calendar-picker');
    calendarList.id = 'calendar-picker';
    calendarList.setAttribute('popover', 'auto');
    calendarList.setAttribute('role', 'group');
    calendarList.setAttribute('aria-label', 'Visible calendars');
    const calendarToggle = button('Calendars', () => {
      const rect = calendarToggle.getBoundingClientRect();
      calendarList.style.setProperty('--calendar-picker-left', `${rect.left}px`);
      calendarList.style.setProperty('--calendar-picker-top', `${rect.bottom}px`);
    }, 'calendar-picker-toggle');
    calendarToggle.setAttribute('popovertarget', calendarList.id);
    calendarToggle.append(icon('m6 9 6 6 6-6'));
    let sourceSignature;
    function updateCalendars(sources) {
      const signature = JSON.stringify(sources);
      if (signature === sourceSignature) return;
      sourceSignature = signature;
      calendars.clear();
      const rows = sources.map((source, i) => {
        const color = calendarPalette[i] ?? `hsl(${((i * 137.508) % 360).toFixed(4)} 58% 44%)`;
        calendars.set(source.id, { ...source, color });
        const row = node('label', null, 'calendar-picker-row');
        const check = node('input'); check.type = 'checkbox';
        check.checked = visibility.get(source.id) ?? source.visible_by_default;
        check.onchange = () => {
          visibility.set(source.id, check.checked);
          try { localStorage.setItem(visibilityKey, JSON.stringify(Object.fromEntries(visibility))); } catch { /* Session-only preference. */ }
          draw();
        };
        const swatch = node('span', null, 'calendar-swatch');
        swatch.style.setProperty('--calendar-source-color', color);
        swatch.setAttribute('aria-hidden', 'true');
        const caption = node('span', source.name);
        if (source.account) caption.append(node('small', source.account));
        row.append(check, swatch, caption);
        return row;
      });
      calendarList.replaceChildren(...rows);
    }
    updateCalendars([localCalendar]);
    navigation.append(button('Today', () => move(0)), previous, next);
    const exportButton = button('Export calendar', async () => {
      exportButton.disabled = true;
      try {
        const written = await invoke('export_calendar');
        if (written) status.textContent = 'Calendar exported.';
      } catch (error) { status.textContent = typeof error === 'string' ? error : 'Could not export the calendar.'; }
      finally { exportButton.disabled = false; }
    });
    options.append(picker, viewButtons, calendarToggle, button('New event', newEvent, 'primary'), exportButton);
    bar.append(navigation, title, options);
    workspace.append(bar, status, surface, details, calendarList);
    root.append(workspace);
    function move(delta) {
      if (!delta) selected = new Date();
      else if (view === 'Month') {
        const first = new Date(selected.getFullYear(), selected.getMonth() + delta, 1);
        const last = new Date(first.getFullYear(), first.getMonth() + 1, 0).getDate();
        selected = shift(first, Math.min(selected.getDate(), last) - 1);
      } else selected = shift(selected, delta * ({ Week: 7, Day: 1, Agenda: agendaDays }[view]));
      void load();
    }
    function range() {
      if (view === 'Month') return [startOfWeek(month()), 42];
      if (view === 'Week') return [startOfWeek(selected), 7];
      return [selected, view === 'Agenda' ? agendaDays : 1];
    }
    function forDay(date) {
      const startOfDay = new Date(date.getFullYear(), date.getMonth(), date.getDate());
      const endOfDay = shift(startOfDay, 1);
      return records.filter((event) => isVisible(event) && event.startDate < endOfDay && event.endDate > startOfDay);
    }
    function openDay(day) {
      selected = day;
      view = 'Day';
      void load();
    }
    function closeMenu(restoreFocus = false) {
      if (!menuListeners) return;
      const anchor = menuAnchor;
      menuListeners.abort();
      menuListeners = menuAnchor = null;
      menu.remove();
      if (restoreFocus && anchor.isConnected) anchor.focus({ preventScroll: true });
    }
    async function deleteEvent(event) {
      const recurring = isSeries(event);
      if (!event.editable || deleting.has(event.id) || !window.confirm(recurring ? 'Delete this entire series?' : 'Delete this event?')) return;
      const prior = canonicalEvent(event);
      deleting.add(event.id);
      status.textContent = recurring ? 'Deleting series...' : 'Deleting event...';
      try {
        await invoke('delete_local_event', { id: event.id, prior });
        await load();
      } catch (error) { status.textContent = String(error); }
      finally { deleting.delete(event.id); }
    }
    function monthCellAt(x, y) {
      return document.elementsFromPoint(x, y).find((el) => el.matches('.calendar-month-cell') && surface.contains(el));
    }
    function copyEvent(event, cut = false) {
      eventClipboard = { event, cut };
      status.textContent = cut ? 'Event cut. Paste on a date to move it.' : 'Event copied. Paste on a date to create a personal copy.';
    }
    function copySeed(event, day, minute) {
      let start = event.startDate, end = event.endDate;
      if (day) {
        start = new Date(day.getFullYear(), day.getMonth(), day.getDate());
        if (event.all_day) {
          const utcDay = (date) => Date.UTC(date.getFullYear(), date.getMonth(), date.getDate());
          end = shift(start, (utcDay(event.endDate) - utcDay(event.startDate)) / 86400000);
        } else {
          if (minute != null) start.setMinutes(minute);
          else start.setHours(event.startDate.getHours(), event.startDate.getMinutes(), event.startDate.getSeconds(), event.startDate.getMilliseconds());
          end = new Date(+start + (event.endDate - event.startDate));
        }
      }
      return { title: event.title, notes: event.notes, location: event.location, coordinates: event.coordinates, color: colorValue(event.color) ?? '', all_day: event.all_day, start, end };
    }
    async function pasteEvent(day, minute) {
      const clipboard = eventClipboard;
      if (!clipboard || moving) return;
      const { cut, event } = clipboard;
      const { start, end, ...fields } = copySeed(event, day, minute);
      if (!cut) {
        edit(null, day, load, { ...fields, start, end });
        return;
      }
      if (!event.editable || isSeries(event)) return;
      moving = true;
      status.textContent = 'Moving event...';
      try {
        await invoke('save_local_event', { id: event.id, prior: canonicalEvent(event), personal: false, fields: {
          ...fields, start: event.all_day ? dateKey(start) : start.toISOString(), end: event.all_day ? dateKey(end) : end.toISOString(),
          timezone: event.timezone || (event.all_day ? 'UTC' : Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'),
        } });
        if (eventClipboard === clipboard) eventClipboard = null;
        await load();
      } catch (error) { status.textContent = String(error); }
      finally { moving = false; }
    }
    const timeAt = (el, y) => {
      const rect = el.getBoundingClientRect();
      return Math.max(0, Math.min(1425, Math.floor((y - rect.top) / rect.height * 96) * 15));
    };
    contextTargets.set(surface, { get day() { return selected; } });
    function openMenu(e, keyboard) {
      const target = e.target;
      let origin = target;
      if (target.closest('a[href]')) return;
      while (origin && origin !== workspace && !contextTargets.has(origin)) origin = origin.parentElement;
      const context = contextTargets.get(origin);
      if (!context) return;
      e.preventDefault();
      const { event } = context;
      const hit = !keyboard && origin.closest('.calendar-month-week') && monthCellAt(e.clientX, e.clientY);
      const day = hit ? contextTargets.get(hit).day : context.day;
      closeMenu();
      hidePreview();
      const inDetails = details.open && details.contains(target);
      const dismissDetails = () => { if (inDetails) details.close(); };
      const minute = !keyboard && origin.matches('.calendar-hour-column') ? timeAt(origin, e.clientY) : null;
      menuAnchor = target.closest('button') || context.anchor || (origin.tabIndex >= 0 ? origin : origin.querySelector('.calendar-date')) || origin;
      const actions = [];
      if (event) {
        const scope = isSeries(event) ? 'series' : 'event';
        if (!inDetails) actions.push(['View event', () => showDetails(day, [event])]);
        if (event.editable) actions.push([`Edit ${scope}`, () => { dismissDetails(); edit(event, day, load); }]);
        actions.push(['Copy event', () => { dismissDetails(); copyEvent(event); }]);
        if (event.editable && !isSeries(event)) actions.push(['Cut event', () => { dismissDetails(); copyEvent(event, true); }]);
        actions.push(['Duplicate as personal event', () => { dismissDetails(); edit(null, day, load, copySeed(event)); }]);
        if (event.editable && !isSeries(event)) actions.push([event.all_day ? 'Convert to timed event' : 'Convert to all-day event', () => {
          dismissDetails(); edit(event, day, load, { convert: true });
        }]);
        if (event.editable) actions.push([`Delete ${scope}`, () => { dismissDetails(); void deleteEvent(event); }]);
      } else {
        actions.push(['Add event', () => {
          const start = parse(dateKey(day));
          if (minute != null) start.setMinutes(minute);
          edit(null, day, load, minute == null ? { start, end: shift(start, 1), all_day: true } : { start });
        }]);
      }
      if (eventClipboard) actions.push(['Paste event', () => { dismissDetails(); void pasteEvent(day, minute); }]);
      if (view !== 'Day') actions.push(['Go to day', () => { dismissDetails(); openDay(day); }]);
      const items = actions.map(([label, action]) => {
        const item = button(label, () => { closeMenu(true); action(); });
        item.setAttribute('role', 'menuitem');
        item.tabIndex = -1;
        return item;
      });
      menu.replaceChildren(...items);
      (inDetails ? details : workspace).append(menu);
      const rect = menuAnchor.getBoundingClientRect();
      const x = keyboard ? rect.left : e.clientX, y = keyboard ? rect.bottom : e.clientY;
      menu.style.left = `${Math.max(4, Math.min(x, document.documentElement.clientWidth - menu.offsetWidth - 4))}px`;
      menu.style.top = `${Math.max(4, Math.min(y, document.documentElement.clientHeight - menu.offsetHeight - 4))}px`;
      menuListeners = new AbortController();
      const { signal } = menuListeners;
      document.addEventListener('pointerdown', (pointer) => {
        if (!menu.contains(pointer.target)) closeMenu();
      }, { capture: true, signal });
      const { scrollLeft, scrollTop } = surface;
      surface.addEventListener('scroll', () => {
        if (surface.scrollLeft !== scrollLeft || surface.scrollTop !== scrollTop) closeMenu(true);
      }, { signal });
      const { innerWidth, innerHeight } = window;
      window.addEventListener('resize', () => {
        if (window.innerWidth !== innerWidth || window.innerHeight !== innerHeight) closeMenu(true);
      }, { signal });
      window.addEventListener('blur', () => closeMenu(true), { signal });
      menu.addEventListener('focusout', (focus) => { if (!menu.contains(focus.relatedTarget)) closeMenu(); }, { signal });
      menu.addEventListener('keydown', (key) => {
        const i = items.indexOf(document.activeElement);
        if (key.key === 'Tab') { closeMenu(true); return; }
        if (!['Escape', 'ArrowDown', 'ArrowUp', 'Home', 'End', 'Enter', ' '].includes(key.key)) return;
        key.preventDefault();
        if (key.key === 'Escape') closeMenu(true);
        else if (key.key === 'ArrowDown') items[(i + 1) % items.length].focus();
        else if (key.key === 'ArrowUp') items[(i + items.length - 1) % items.length].focus();
        else if (key.key === 'Home') items[0].focus();
        else if (key.key === 'End') items.at(-1).focus();
        else if (key.key === 'Enter' || key.key === ' ') document.activeElement.click();
      }, { signal });
      items[0].focus({ preventScroll: true });
    }
    for (const region of [surface, details]) {
      region.addEventListener('contextmenu', (e) => openMenu(e, e.button !== 2));
      region.addEventListener('keydown', (e) => {
        if (menu.contains(e.target)) return;
        if (!e.repeat && (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10'))) openMenu(e, true);
      });
    }
    details.addEventListener('close', () => { if (details.contains(menu)) closeMenu(); });
    function dayButton(day, label) {
      const key = dateKey(day);
      const el = button(label, () => openDay(day), 'calendar-date');
      el.dataset.date = key;
      contextTargets.set(el, { day });
      el.setAttribute('aria-label', dayLabel.format(day));
      if (key === dateKey(new Date())) el.setAttribute('aria-current', 'date');
      return el;
    }
    function eventDescription(event) {
      if (event.all_day) {
        return `All day | ${shortDate.formatRange(event.startDate, shift(event.endDate, -1))}`;
      }
      if (dateKey(event.startDate) === dateKey(event.endDate)) {
        return `${shortDate.format(event.startDate)} | ${timeLabel.formatRange(event.startDate, event.endDate)}`;
      }
      return `${shortDate.format(event.startDate)}, ${timeLabel.format(event.startDate)} - ${shortDate.format(event.endDate)}, ${timeLabel.format(event.endDate)}`;
    }
    function hidePreview() {
      clearTimeout(previewTimer);
      previewAnchor?.removeAttribute('aria-describedby');
      previewAnchor = null;
      preview.remove();
    }
    function queuePreview(anchor, event) {
      if (menuListeners || details.open || previewAnchor === anchor) return;
      hidePreview();
      previewAnchor = anchor;
      previewTimer = setTimeout(() => {
        if (!anchor.isConnected || menuListeners || details.open) return hidePreview();
        eventColor(preview, event);
        preview.replaceChildren(node('strong', event.title), node('p', eventDescription(event)));
        if (event.location) preview.append(node('p', event.location, 'calendar-preview-excerpt'));
        if (event.notes) preview.append(node('p', event.notes, 'calendar-preview-excerpt'));
        workspace.append(preview);
        const rect = anchor.getBoundingClientRect();
        const gap = 6;
        preview.style.left = `${Math.max(gap, Math.min(rect.left, document.documentElement.clientWidth - preview.offsetWidth - gap))}px`;
        const below = rect.bottom + gap;
        const top = below + preview.offsetHeight <= window.innerHeight ? below : rect.top - gap - preview.offsetHeight;
        preview.style.top = `${Math.max(gap, top)}px`;
        anchor.setAttribute('aria-describedby', preview.id);
      }, 300);
    }
    surface.addEventListener('scroll', hidePreview);
    function eventRow(event, day) {
      const row = node('article', null, 'record calendar-event-record');
      eventColor(row, event);
      row.tabIndex = 0;
      contextTargets.set(row, { day, event });
      row.append(node('h3', event.title), node('p', eventDescription(event)));
      if (event.location) row.append(linkedText(event.location, 'calendar-event-location'));
      window.InkwellMeeting?.renderDetails?.(row, event.location, event.notes);
      if (event.id < 0) row.append(node('p', 'Personal calendar'));
      if (isSeries(event)) {
        const { frequency, interval = 1 } = event.recurrence ?? {};
        const units = { daily: 'day', weekly: 'week', monthly: 'month', yearly: 'year' };
        const unit = units[frequency];
        row.append(node('p', unit ? `Repeats every ${interval === 1 ? unit : `${interval} ${unit}s`}` : 'Recurring event'));
      }
      if (event.notes) row.append(linkedText(event.notes, 'contact-notes calendar-event-notes'));
      if (!event.editable) row.append(node('p', readOnlyReason(event), 'metadata'));
      const actions = node('div', null, 'calendar-record-actions');
      if (event.editable) actions.append(button(isSeries(event) ? 'Edit series' : 'Edit event', () => {
        if (details.open) details.close();
        edit(event, day, load);
      }));
      const more = button('Event actions', (e) => openMenu(e, true));
      more.setAttribute('aria-haspopup', 'menu');
      actions.append(more);
      row.append(actions);
      return row;
    }
    function showDetails(day, entries) {
      hidePreview();
      const heading = node('h2', dayLabel.format(day)); heading.id = 'calendar-details-title';
      const header = node('div', null, 'calendar-details-header');
      header.append(heading, button('Close', () => details.close()));
      details.replaceChildren(header, ...entries.map((event) => eventRow(event, day)));
      details.showModal();
    }
    function eventButton(event, day, style, label = event.title) {
      const el = button(label, () => showDetails(day, [event]), style);
      contextTargets.set(el, { day, event });
      el.setAttribute('aria-label', `${event.title} | ${eventDescription(event)}`);
      if (event.all_day) el.classList.add('calendar-all-day');
      eventColor(el, event);
      el.addEventListener('pointerenter', (e) => { if (e.pointerType !== 'touch') queuePreview(el, event); });
      el.addEventListener('pointerleave', () => { if (previewAnchor === el && document.activeElement !== el) hidePreview(); });
      el.addEventListener('focus', () => queuePreview(el, event));
      el.addEventListener('blur', () => { if (previewAnchor === el) hidePreview(); });
      el.addEventListener('keydown', (e) => { if (e.key === 'Escape' && previewAnchor === el) hidePreview(); });
      return el;
    }
    function chips(cell, day, entries, limit) {
      for (const event of entries.slice(0, limit)) {
        const label = event.all_day || dateKey(event.startDate) !== dateKey(day)
          ? event.title : `${timeLabel.format(event.startDate)} ${event.title}`;
        cell.append(eventButton(event, day, 'calendar-chip', label));
      }
      if (entries.length > limit) {
        const more = button(`+${entries.length - limit} more`, () => showDetails(day, entries), 'calendar-more');
        more.setAttribute('aria-label', `${more.textContent} on ${dayLabel.format(day)}`);
        cell.append(more);
      }
    }
    function monthDrag(grid, cells, dates) {
      let drag, suppressClick = false;
      const indexAt = (e) => cells.indexOf(monthCellAt(e.clientX, e.clientY));
      function clearDrag() {
        for (const cell of grid.querySelectorAll('.calendar-drag-range')) cell.classList.remove('calendar-drag-range');
        drag = null;
        if (draggingMonth !== grid) return;
        draggingMonth = null;
        // Let the browser finish delivering the click on the captured pointer first.
        if (pendingMonthDraw) requestAnimationFrame(() => { if (pendingMonthDraw && !draggingMonth && grid.isConnected) draw(); });
      }
      grid.addEventListener('pointerdown', (e) => {
        if (!e.isPrimary || e.button !== 0) return;
        suppressClick = false;
        const target = e.target;
        // Date buttons can start a drag without disabling touch scrolling on empty cells.
        if (target.closest('.calendar-chip, .calendar-more') || (e.pointerType === 'touch' && !target.closest('.calendar-date'))) return;
        const index = cells.indexOf(target.closest('.calendar-month-cell'));
        if (index < 0) return;
        drag = { index, last: index, pointer: e.pointerId };
        draggingMonth = grid;
        target.setPointerCapture(e.pointerId);
      });
      grid.addEventListener('pointermove', (e) => {
        if (drag?.pointer !== e.pointerId) return;
        const index = indexAt(e);
        if (index < 0 || index === drag.last) return;
        drag.last = index;
        suppressClick = true;
        const first = Math.min(drag.index, index), last = Math.max(drag.index, index);
        cells.forEach((cell, i) => cell.classList.toggle('calendar-drag-range', i >= first && i <= last));
      });
      grid.addEventListener('pointerup', (e) => {
        if (drag?.pointer !== e.pointerId) return;
        const startIndex = drag.index, endIndex = indexAt(e);
        clearDrag();
        if (endIndex === startIndex) return;
        suppressClick = true;
        if (endIndex < 0) return;
        const start = dates[Math.min(startIndex, endIndex)], end = shift(dates[Math.max(startIndex, endIndex)], 1);
        edit(null, start, load, { start, end, all_day: true });
      });
      grid.addEventListener('lostpointercapture', (e) => { if (drag?.pointer === e.pointerId) clearDrag(); });
      grid.addEventListener('click', (e) => {
        if (suppressClick && e.detail) { e.preventDefault(); e.stopPropagation(); suppressClick = false; }
      }, true);
      grid.addEventListener('keydown', (e) => {
        if (e.key === 'Escape' && drag) { suppressClick = true; clearDrag(); }
      });
    }
    function drawMonth(dates) {
      const grid = node('div', null, 'calendar-month');
      const weekdaysRow = node('div', null, 'calendar-month-weekdays');
      weekdaysRow.append(...dates.slice(0, 7).map((day) => node('div', weekdays.format(day), 'calendar-weekday')));
      grid.append(weekdaysRow);
      const cells = [], activeMonth = month().getMonth();
      for (let offset = 0; offset < dates.length; offset += 7) {
        const week = node('div', null, 'calendar-month-week');
        const days = dates.slice(offset, offset + 7), after = shift(days[6], 1);
        const entries = days.map(forDay);
        days.forEach((day, i) => {
          const cell = node('div', null, 'calendar-month-cell');
          contextTargets.set(cell, { day });
          if (day.getMonth() !== activeMonth) cell.classList.add('calendar-outside');
          cell.style.gridColumn = i + 1;
          cell.append(dayButton(day, String(day.getDate())));
          cells.push(cell);
          week.append(cell);
        });
        const segments = new Map();
        entries.forEach((events, i) => events.forEach((event) => {
          const existing = segments.get(event);
          if (existing) existing.last = i;
          else segments.set(event, { event, first: i, last: i, before: event.startDate < days[0], after: event.endDate > after });
        }));
        const spansDays = ({ first, last, before, after }) => first !== last || before || after;
        // Reserve continuous lanes for spanning events before filling empty slots with single-day events.
        const lanes = [], hidden = Array(7).fill(0);
        let limit = 2;
        for (const segment of [...segments.values()].sort((a, b) => Number(spansDays(b)) - Number(spansDays(a)))) {
          const { event, first, last, before, after: continues } = segment;
          const mask = ((1 << (last - first + 1)) - 1) << first;
          const free = lanes.findIndex((used) => !(used & mask));
          const lane = free < 0 ? lanes.length : free;
          if (lane >= limit && !spansDays(segment)) {
            hidden[first]++;
            continue;
          }
          limit = Math.max(limit, lane + 1);
          lanes[lane] = (lanes[lane] || 0) | mask;
          const day = days[first];
          const label = event.all_day || before ? event.title : `${timeLabel.format(event.startDate)} ${event.title}`;
          const chip = eventButton(event, day, 'calendar-chip', label);
          if (spansDays(segment)) chip.classList.add('calendar-spanning');
          if (before) chip.classList.add('calendar-continues-before');
          if (continues) chip.classList.add('calendar-continues-after');
          chip.style.gridColumn = `${first + 1} / ${last + 2}`;
          chip.style.gridRow = lane + 2;
          week.append(chip);
        }
        week.style.setProperty('--calendar-lanes', limit);
        hidden.forEach((count, i) => {
          if (!count) return;
          const more = button(`+${count} more`, () => showDetails(days[i], entries[i]), 'calendar-more');
          more.setAttribute('aria-label', `${more.textContent} on ${dayLabel.format(days[i])}`);
          contextTargets.set(more, { day: days[i] });
          more.style.gridColumn = i + 1;
          more.style.gridRow = limit + 2;
          week.append(more);
        });
        grid.append(week);
      }
      monthDrag(grid, cells, dates);
      surface.append(grid);
    }
    function drawTimeline(dates) {
      const timeline = node('div', null, 'calendar-timeline');
      timeline.style.setProperty('--calendar-days', dates.length);
      const header = node('div', null, 'calendar-timeline-header');
      header.append(node('div', 'Local time', 'calendar-time-caption'));
      for (const day of dates) {
        const cell = node('div', null, 'calendar-timeline-date');
        cell.append(node('span', weekdays.format(day), 'calendar-weekday'));
        if (view === 'Week') cell.append(dayButton(day, String(day.getDate())));
        else {
          const date = node('span', String(day.getDate()), 'calendar-date');
          if (dateKey(day) === dateKey(new Date())) date.setAttribute('aria-current', 'date');
          cell.append(date);
        }
        header.append(cell);
      }
      header.append(node('div', 'All day', 'calendar-time-caption'));
      const track = node('div', null, 'calendar-time-grid');
      const ruler = node('div', null, 'calendar-hour-ruler');
      for (let hour = 0; hour < 24; hour++) {
        const label = node('span', timeLabel.format(new Date(2000, 0, 1, hour)), 'calendar-hour');
        label.style.top = percentOfDay(hour * 60);
        ruler.append(label);
      }
      track.append(ruler);
      for (const day of dates) {
        const entries = forDay(day);
        const allDay = node('div', null, 'calendar-all-day-cell');
        chips(allDay, day, entries.filter((event) => event.all_day), 2);
        header.append(allDay);
        const column = node('div', null, 'calendar-hour-column');
        column.tabIndex = 0;
        contextTargets.set(column, { day });
        contextTargets.set(allDay, { day, anchor: column });
        column.setAttribute('role', 'group');
        column.setAttribute('aria-label', dayLabel.format(day));
        column.onclick = (e) => {
          if (e.target !== column) return;
          const minute = timeAt(column, e.clientY);
          const start = parse(dateKey(day)); start.setMinutes(minute);
          edit(null, day, load, { start });
        };
        for (const { event, start, end, lane, lanes } of timedBlocks(day, entries)) {
          const label = dateKey(event.startDate) === dateKey(day) ? `${timeLabel.format(event.startDate)} ${event.title}` : event.title;
          const el = eventButton(event, day, 'calendar-time-event', label);
          Object.assign(el.style, {
            top: percentOfDay(start), height: percentOfDay(end - start),
            insetInlineStart: `${lane / lanes * 100}%`, width: `${100 / lanes}%`,
          });
          column.append(el);
        }
        track.append(column);
      }
      timeline.append(header, track);
      surface.append(timeline);
      return track.offsetHeight / 3; // Start at 08:00 local time.
    }
    function isVisible(event) {
      const id = event.calendar_id ?? localCalendar.id;
      return visibility.get(id) ?? calendars.get(id)?.visible_by_default ?? true;
    }
    function draw() {
      pendingMonthDraw = false;
      draggingMonth = null;
      closeMenu(true);
      hidePreview();
      const [first, days] = range();
      const dates = Array.from({ length: days }, (_, i) => shift(first, i));
      picker.value = dateKey(selected);
      for (const control of viewButtons.children) control.setAttribute('aria-pressed', String(control.dataset.view === view));
      previous.setAttribute('aria-label', `Previous ${view.toLowerCase()}`);
      next.setAttribute('aria-label', `Next ${view.toLowerCase()}`);
      title.textContent = view === 'Month' ? monthLabel.format(month()) : view === 'Day'
        ? dayLabel.format(selected) : shortDate.formatRange(first, dates.at(-1));
      const focusedDay = surface.contains(document.activeElement) && document.activeElement.dataset.date;
      const previousView = surface.dataset.mode;
      const sameView = previousView === view;
      if (previousView === 'Week' || previousView === 'Day') timelineScroll.set(previousView, surface.scrollTop);
      const left = sameView ? surface.scrollLeft : 0;
      surface.dataset.mode = view;
      surface.replaceChildren();
      if (view === 'Month') drawMonth(dates);
      else if (view === 'Week' || view === 'Day') {
        const initialTop = drawTimeline(dates);
        surface.scrollTop = timelineScroll.get(view) ?? initialTop;
      } else {
        const agenda = node('section', null, 'calendar-list');
        for (const day of dates) {
          const entries = forDay(day);
          if (entries.length) {
            const group = node('section');
            contextTargets.set(group, { day });
            group.append(node('h2', dayLabel.format(day)), ...entries.map((event) => eventRow(event, day)));
            agenda.append(group);
          }
        }
        if (!agenda.hasChildNodes() && !status.textContent) agenda.append(node('p', 'No events in this date range.'));
        surface.append(agenda);
      }
      if (!sameView && view !== 'Week' && view !== 'Day') surface.scrollTop = 0;
      surface.scrollLeft = left;
      if (focusedDay) (surface.querySelector(`[data-date="${focusedDay}"]`) || surface).focus({ preventScroll: true });
    }
    async function load() {
      if (!surface.isConnected) return;
      const id = ++ticket;
      const [first, days] = range();
      records = [];
      status.textContent = 'Loading calendar...';
      draw();
      try {
        // The backend bounds use stored date prefixes, not browser-local dates.
        const data = await invoke('events', { start: dateKey(shift(first, -1)), end: dateKey(shift(first, days + 1)) });
        if (id !== ticket || !surface.isConnected) return;
        updateCalendars(data.calendars ?? [localCalendar]);
        // Also accept event-only responses from older preview builds.
        records = (data.events ?? data).map((event) => ({ ...event,
          calendarColor: calendars.get(event.calendar_id ?? localCalendar.id)?.color,
          startDate: parse(event.start, event.all_day), endDate: parse(event.end, event.all_day),
        }))
          .filter((event) => event.endDate > event.startDate)
          .sort((a, b) => Number(b.all_day) - Number(a.all_day) || a.startDate - b.startDate);
        status.textContent = '';
        if (draggingMonth) pendingMonthDraw = true;
        else draw();
      } catch (error) { if (id === ticket && surface.isConnected) status.textContent = String(error); }
    }
    void load();
  }
  function edit(event, selected, reload, seed = {}) {
      const dialog = document.getElementById('event-dialog');
      const form = document.getElementById('event-form');
      const feedback = document.getElementById('event-status');
      if (dialog.open || (event && !event.editable)) return false;
      const input = form.elements;
      const allDay = input.all_day;
      let working = false;
      const time = key => `${input[key + '_hour'].value}:${input[key + '_minute'].value}`;
      function clockVisibility() {
        form.querySelectorAll('.event-clock').forEach(clock => clock.hidden = allDay.checked);
        document.getElementById('event-exclusive').hidden = !allDay.checked;
      }
      function assignDates(start, end) {
        clockVisibility();
        for (const [key, date] of [['start', start], ['end', end]]) {
          input[key].value = dateKey(date);
          for (const [unit, count, value] of [['hour', 24, date.getHours()], ['minute', 60, date.getMinutes()]]) {
            const field = input[key + '_' + unit];
            if (!field.length) for (let i = 0; i < count; i++) field.add(new Option(pad(i), pad(i)));
            field.value = pad(value);
          }
        }
      }
      document.getElementById('event-title').textContent = event ? 'Edit event' : 'New event';
      input.title.value = event?.title ?? (typeof seed.title === 'string' ? seed.title.trim().slice(0, 200) : '');
      input.location.value = event?.location ?? (typeof seed.location === 'string' ? seed.location.slice(0, 500) : '');
      // Store the pin with the address so Outlook and calendar exports retain it too.
      const pin = /(?:^| · )(-?\d{1,2}\.\d{6}), (-?\d{1,3}\.\d{6})$/.exec(input.location.value);
      if (pin?.index) input.location.value = input.location.value.slice(0, pin.index);
      const locations = window.InkwellLocations?.mount(document.getElementById('event-location-tools'), input.location, pin ? { lat: Number(pin[1]), lon: Number(pin[2]) } : seed.coordinates);
      dialog.addEventListener('close', () => locations?.dispose(), { once: true });
      input.notes.value = event?.notes ?? (typeof seed.notes === 'string' ? seed.notes.slice(0, 10000) : '');
      const currentColor = colorValue(event?.color ?? seed.color);
      input.default_color.checked = !currentColor;
      input.color.value = currentColor ?? '#4285f4';
      const syncColor = () => { input.color.disabled = input.default_color.checked; };
      input.default_color.onchange = syncColor;
      syncColor();
      allDay.checked = event?.all_day ?? seed.all_day ?? false;
      const canonical = event ? canonicalEvent(event) : null;
      const defaultStart = seed.start instanceof Date ? seed.start : new Date(selected.getFullYear(), selected.getMonth(), selected.getDate(), 9);
      const defaultEnd = seed.end instanceof Date ? seed.end : (allDay.checked ? shift(defaultStart, 1) : new Date(+defaultStart + 3600000));
      assignDates(canonical ? parse(canonical.start, allDay.checked) : defaultStart, canonical ? parse(canonical.end, allDay.checked) : defaultEnd);
      const frequency = input.frequency;
      const repeatOptions = document.getElementById('event-repeat-options');
      const repeatDays = document.getElementById('event-repeat-days');
      const weekdays = [...repeatDays.querySelectorAll('input')];
      const recurrence = event?.recurrence ?? {};
      frequency.value = recurrence.frequency ?? 'none';
      input.interval.value = recurrence.interval ?? 1;
      input.count.value = recurrence.count ?? 10;
      input.until.value = recurrence.until ?? '';
      weekdays.forEach((day) => { day.checked = recurrence.weekdays?.includes(day.value) ?? false; });
      const monthly = document.getElementById('month-options');
      const codes = ['SU','MO','TU','WE','TH','FR','SA'];
      if (!input.month_day.length) {
        for (let i = 1; i <= 31; i++) input.month_day.add(new Option(String(i), String(i)));
        codes.forEach((code, index) => input.month_weekday.add(new Option(new Date(2026, 2, 1 + index).toLocaleDateString([], { weekday: 'long' }), code)));
      }
      input.month_mode.value = recurrence.ordinal ? 'weekday' : 'date';
      input.month_day.value = String(recurrence.month_day || parse(input.start.value).getDate());
      input.ordinal.value = String(recurrence.ordinal || 1);
      input.month_weekday.value = recurrence.ordinal ? recurrence.weekdays[0] : codes[parse(input.start.value).getDay()];
      input.start.onchange = () => {
        if (input.start.value && frequency.value !== 'monthly') {
          const start = parse(input.start.value);
          input.month_day.value = String(start.getDate());
          input.month_weekday.value = codes[start.getDay()];
        }
      };
      const recurring = recurrence.frequency && recurrence.frequency !== 'none';
      document.getElementById('event-calendar-info').textContent = [
        !event || event.id < 0 ? 'Personal calendar • Stored in this Inkwell workspace, not sent to Outlook.' : '',
        recurring ? 'Changes apply to the entire series.' : '',
      ].filter(Boolean).join(' ');
      const showRepeatOptions = () => {
        repeatOptions.hidden = frequency.value === 'none';
        repeatDays.hidden = frequency.value !== 'weekly';
        for (const field of [input.interval, input.count, input.until]) field.disabled = repeatOptions.hidden;
        repeatDays.disabled = repeatDays.hidden;
        monthly.disabled = monthly.hidden = frequency.value !== 'monthly';
        input.month_day.hidden = input.month_mode.value !== 'date';
        input.ordinal.hidden = input.month_weekday.hidden = !input.month_day.hidden;
      };
      input.month_mode.onchange = frequency.onchange = showRepeatOptions;
      showRepeatOptions();
      allDay.onchange = () => {
        const before = key => parse(input[key].value + (allDay.checked ? `T${time(key)}` : ''));
        const start = before('start'), end = before('end');
        if (!Number.isFinite(+start) || !Number.isFinite(+end)) {
          clockVisibility();
          return;
        }
        if (allDay.checked) {
          const exclusiveEnd = wallMinute(end) || end.getMilliseconds() ? shift(end, 1) : end;
          assignDates(start, dateKey(exclusiveEnd) > dateKey(start) ? exclusiveEnd : shift(start, 1));
        } else {
          const last = end > start ? shift(end, -1) : shift(start, 0);
          start.setHours(9); last.setHours(10);
          assignDates(start, last);
        }
      };
      if (seed.convert) {
        allDay.checked = !allDay.checked;
        allDay.onchange();
      }
      feedback.textContent = '';
      const remove = document.getElementById('delete-event'); remove.hidden = !event;
      async function perform(command, args) {
        if (working) return;
        working = true;
        const actions = [...form.querySelectorAll('button')]; actions.forEach((action) => action.disabled = true);
        try { await invoke(command, args); dialog.close(); await reload?.(); }
        catch (error) { feedback.textContent = String(error); }
        finally { working = false; actions.forEach((action) => action.disabled = false); }
      }
      dialog.oncancel = (e) => { if (working) e.preventDefault(); };
      document.getElementById('cancel-event').onclick = () => { if (!working) dialog.close(); };
      remove.textContent = recurring ? 'Delete series' : 'Delete event';
      remove.onclick = event ? () => { if (window.confirm(recurring ? 'Delete this entire series?' : 'Delete this event?')) void perform('delete_local_event', { id: event.id, prior: canonical }); } : null;
      form.onsubmit = (e) => {
        e.preventDefault();
        const { title, location, notes, start, end } = Object.fromEntries(new FormData(form));
        const point = locations?.coordinates();
        const coords = point && `${point.lat.toFixed(6)}, ${point.lon.toFixed(6)}`;
        const coordinateOnly = /^\s*[+-]?[\d.]+\s*,\s*[+-]?[\d.]+\s*$/.test(location);
        const place = !coords ? location : coordinateOnly ? coords : [location, coords].filter(Boolean).join(' · ');
        if (place.length > 500) { feedback.textContent = 'Shorten the location to include the map coordinates.'; return; }
        const fields = { title, location: place, notes, start, end, all_day: allDay.checked,
          color: input.default_color.checked ? '' : colorValue(input.color.value) ?? '' };
        fields.timezone = fields.all_day ? 'UTC' : (Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC');
        if (frequency.value !== 'none') {
          fields.recurrence = { frequency: frequency.value, interval: Number(input.interval.value), count: Number(input.count.value),
            until: input.until.value || null, weekdays: weekdays.filter((day) => !repeatDays.disabled && day.checked).map((day) => day.value) };
        }
        if (frequency.value === 'monthly') {
          if (input.month_mode.value === 'date') fields.recurrence.month_day = Number(input.month_day.value);
          else { fields.recurrence.ordinal = Number(input.ordinal.value); fields.recurrence.weekdays = [input.month_weekday.value]; }
        }
        if (!fields.all_day) {
          const start = parse(`${fields.start}T${time('start')}`), end = parse(`${fields.end}T${time('end')}`);
          if ([['start',start],['end',end]].some(([key, date]) => `${pad(date.getHours())}:${pad(date.getMinutes())}` !== time(key))) { feedback.textContent = 'That time does not exist in this time zone. Choose another time.'; return; }
          if (!Number.isFinite(+start) || !Number.isFinite(+end)) { feedback.textContent = 'Enter valid event times.'; return; }
          fields.start = start.toISOString(); fields.end = end.toISOString();
        }
        if (fields.end <= fields.start) { feedback.textContent = 'The event must end after it starts.'; return; }
        void perform('save_local_event', { id: event?.id ?? null, prior: canonical, fields, personal: !event });
      };
      dialog.showModal();
      return true;
  }
  function openFromMail(seed) {
    return edit(null, new Date(), null, seed ?? {});
  }
  return { mount, openFromMail };
})();
