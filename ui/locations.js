(() => {
  'use strict';
  const key = 'inkwell.locationPresets.v1';
  const defaults = ['OOO', 'Teams', 'Google Meet', 'Zoom'];
  const cache = new Map(); // Session only: don't persist addresses with presets.
  const mounted = new WeakMap();
  const normalize = text => text.trim().toLowerCase();
  const valid = p => Number.isFinite(p?.lat) && Number.isFinite(p.lon) && Math.abs(p.lat) <= 90 && Math.abs(p.lon) <= 180;
  const coords = p => valid(p) ? { lat: p.lat, lon: p.lon } : null;
  const format = p => `${p.lat.toFixed(6)}, ${p.lon.toFixed(6)}`;
  const lookup = args => window.__TAURI__.core.invoke('geocode', args);

  function presets() {
    try {
      const entries = JSON.parse(localStorage.getItem(key));
      if (Array.isArray(entries) && entries.every(item => typeof item === 'string')) return entries;
    } catch { /* Storage may be disabled. */ }
    return defaults;
  }

  function settings(container) {
    container.innerHTML = `<div class="iw-locations">
      <label>Location presets (one per line)<textarea rows="5"></textarea></label>
      <div><button type="button">Save presets</button> <button type="button">Restore defaults</button></div>
      <small role="status">Stored on this device. Presets are not sent to Photon.</small></div>`;
    const editor = container.querySelector('textarea');
    const [save, reset] = container.querySelectorAll('button');
    editor.value = presets().join('\n');
    function store(entries) {
      const status = container.querySelector('small');
      try {
        localStorage.setItem(key, JSON.stringify(entries));
        editor.value = entries.join('\n');
        status.textContent = 'Location presets saved.';
      } catch { status.textContent = 'Could not save presets on this device.'; }
    }
    save.onclick = () => store([...new Set(editor.value.split('\n').map(s => s.trim()).filter(Boolean))]);
    reset.onclick = () => store(defaults);
  }

  function mount(container, input, seedCoords) {
    mounted.get(container)?.dispose();
    container.innerHTML = `<div class="iw-locations">
      <div class="iw-choices" role="listbox" id="location-options" aria-label="Location suggestions" hidden></div>
      <div class="iw-actions"><button type="button" aria-expanded="false">Show map</button>
        <span class="iw-position" hidden><output class="iw-coordinates"></output>
          <button type="button" title="Copy coordinates" aria-label="Copy coordinates"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8 8h12v12H8zM16 8V4H4v12h4"/></svg></button>
        </span>
      </div>
      <small role="status"></small>
      <div class="iw-map" hidden>
        <div class="iw-surface" tabindex="0" aria-label="Map. Drag or use arrows to pan, plus or minus to zoom, Enter to select center."><div class="iw-tiles"></div><span class="iw-pin" hidden></span></div>
        <div class="iw-zoom"><button type="button" aria-label="Zoom in">+</button><button type="button" aria-label="Zoom out">−</button></div>
        <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener">© OpenStreetMap contributors</a>
      </div></div>`;
    const get = selector => container.querySelector(selector);
    const choices = get('.iw-choices'), status = get('small'), output = get('.iw-coordinates');
    const toggle = get('.iw-actions button'), map = get('.iw-map'), copy = get('.iw-position button');
    const events = new AbortController();
    const listen = (type, handler) => input.addEventListener(type, handler, {signal: events.signal});
    const hint = 'Address suggestions use Photon. Map tiles use OpenStreetMap.';
    input.placeholder = 'Address, preset or latitude, longitude';
    input.setAttribute('role', 'combobox');
    input.setAttribute('aria-controls', choices.id);
    input.setAttribute('aria-autocomplete', 'list');
    let point = coords(seedCoords), value = input.value, generation = 0, view, lookupTimer, active = -1;
    function close() {
      choices.hidden = true; active = -1;
      input.setAttribute('aria-expanded', 'false'); input.removeAttribute('aria-activedescendant');
    }
    function positionLabel() {
      get('.iw-position').hidden = !point;
      output.textContent = point ? format(point) : '';
      view?.mark(point);
    }
    function showMap() {
      map.hidden = false;
      toggle.textContent = 'Hide map'; toggle.setAttribute('aria-expanded', 'true');
      view ??= createMap(map, point, pick);
      if (point) view.center(point);
    }
    function select(label, position) {
      clearTimeout(lookupTimer); generation++; close();
      input.value = value = label; point = position;
      positionLabel(); status.textContent = hint;
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.dispatchEvent(new Event('change', { bubbles: true }));
    }
    function suggest() {
      close(); choices.replaceChildren();
      const query = normalize(input.value);
      if (!query || point || document.activeElement !== input) return;
      const local = presets();
      const matches = local.filter(label => normalize(label).includes(query)).map(label => ({label}));
      const seen = new Set(local.map(normalize));
      for (const item of cache.get(query) || [...cache.values()].flat().filter(item => normalize(item.label).includes(query))) {
        if (!seen.has(normalize(item.label))) matches.push(item);
        seen.add(normalize(item.label));
      }
      for (const item of matches.slice(0, 10)) {
        const option = document.createElement('div');
        option.id = 'place-option-' + choices.childElementCount;
        option.setAttribute('role', 'option'); option.textContent = item.label;
        option.onmousedown = event => event.preventDefault();
        option.onclick = () => { select(item.label, coords(item)); if (point) showMap(); };
        choices.append(option);
      }
      choices.hidden = !choices.childElementCount;
      input.setAttribute('aria-expanded', String(!choices.hidden));
    }
    async function search(query, id) {
      status.textContent = 'Looking up addresses…';
      try {
        const results = await lookup({query, lat:null, lon:null});
        if (id !== generation) return;
        const items = results.filter(item => valid(item) && typeof item.label === 'string' && item.label.trim());
        cache.set(normalize(query), items.slice(0,10));
        if (cache.size > 40) cache.delete(cache.keys().next().value);
        suggest(); status.textContent = items.length ? hint : 'No places found. Try a city or street address.';
      } catch { if (generation === id) status.textContent = 'Photon unavailable. You can still type a location.'; }
    }
    function edit() {
      if (value === input.value) return;
      value = input.value; generation++; clearTimeout(lookupTimer);
      point = null; status.textContent = hint;
      const query = normalize(value);
      const pair = /^([+-]?\d{1,3}(?:\.\d+)?)\s*,\s*([+-]?\d{1,3}(?:\.\d+)?)$/.exec(query);
      if (pair) {
        point = coords({lat: Number(pair[1]), lon: Number(pair[2])});
        if (point) showMap();
        else status.textContent = 'Latitude must be between -90 and 90; longitude between -180 and 180.';
      }
      positionLabel(); suggest();
      if (query.length >= 3 && !/^[+\d.,\s-]+$/.test(query) && !query.includes('://') && !query.includes('@') &&
          !presets().some(label => normalize(label).includes(query)) && !cache.has(query)) {
        const id = generation;
        lookupTimer = setTimeout(() => search(value.trim(), id), 350);
      }
    }
    listen('input', edit); listen('change', edit); listen('focus', suggest); listen('blur', close);
    listen('keydown', event => {
      if (choices.hidden) return;
      if (event.key === 'Escape') {event.preventDefault(); close(); return;}
      if (event.key === 'Enter' && active >= 0) {event.preventDefault(); choices.children[active].click(); return;}
      if (!['ArrowDown','ArrowUp'].includes(event.key)) return;
      event.preventDefault();
      const count = choices.childElementCount;
      active = active < 0 ? (event.key === 'ArrowDown' ? 0 : count - 1) : (active + (event.key === 'ArrowDown' ? 1 : -1) + count) % count;
      [...choices.children].forEach((el,i) => el.setAttribute('aria-selected', String(i === active)));
      input.setAttribute('aria-activedescendant', choices.children[active].id);
      choices.children[active].scrollIntoView({block:'nearest'});
    });
    copy.onclick = async () => {
      if (!point) return;
      try { await window.__TAURI__.core.invoke('draft_clipboard', {text:format(point)}); status.textContent = 'Coordinates copied.'; }
      catch { status.textContent = 'Could not copy coordinates.'; }
    };
    async function pick(position) {
      select(format(position), position);
      const id = generation;
      status.textContent = 'Looking up address…';
      try {
        const [item] = await lookup({query: null, ...position});
        if (generation !== id) return;
        if (item?.label?.trim()) return select(item.label, position);
      } catch { /* Keep the exact selected position, even offline. */ }
      if (generation === id) status.textContent = 'No address available. Using coordinates.';
    }
    toggle.onclick = () => {
      if (map.hidden) return showMap();
      map.hidden = true; toggle.textContent = 'Show map'; toggle.setAttribute('aria-expanded', 'false');
    };
    close(); positionLabel(); status.textContent = hint;
    const controller = {
      coordinates: () => input.value === value ? coords(point) : null,
      dispose() {
        if (events.signal.aborted) return;
        generation++;
        clearTimeout(lookupTimer);
        events.abort();
        view?.dispose();
        mounted.delete(container);
        container.replaceChildren();
      }
    };
    mounted.set(container, controller);
    return controller;
  }

  function createMap(map, marker, pick) {
    const surface = map.querySelector('.iw-surface'), tiles = map.querySelector('.iw-tiles'), pin = map.querySelector('.iw-pin');
    const clamp = (n, min, max) => Math.max(min, Math.min(n, max));
    const wrap = x => x - Math.floor(x);
    // Normalized Web Mercator world coordinates, independent of tile zoom.
    function project({lat, lon}) {
      const radians = clamp(lat, -85.05112878, 85.05112878) * Math.PI / 180;
      return {x: wrap(lon / 360 + .5), y: clamp(.5 - Math.asinh(Math.tan(radians)) / (2 * Math.PI), 0, 1)};
    }
    let center = marker ? project(marker) : {x: .5, y: .4};
    let zoom = marker ? 15 : 1, drag, frame;
    const size = () => 256 * 2 ** zoom;
    const offset = (dx, dy) => ({x: wrap(center.x + dx / size()), y: clamp(center.y + dy / size(), 0, 1)});
    function render() {
      if (map.hidden || !surface.clientWidth) return;
      const width = surface.clientWidth, height = surface.clientHeight, count = 2 ** zoom;
      const left = Math.round(center.x * size() - width / 2), top = Math.round(center.y * size() - height / 2);
      const stale = new Map([...tiles.children].map(img => [img.dataset.tile, img]));
      for (let x = Math.floor(left / 256); x * 256 < left + width; x++) {
        for (let y = Math.max(0, Math.floor(top / 256)); y < count && y * 256 < top + height; y++) {
          const id = `${zoom}/${x}/${y}`;
          let img = stale.get(id);
          if (!img) {
            img = new Image();
            img.alt = '';
            img.dataset.tile = id;
            img.src = `https://tile.openstreetmap.org/${zoom}/${((x % count) + count) % count}/${y}.png`;
            tiles.append(img);
          }
          stale.delete(id);
          img.style.transform = `translate(${x * 256 - left}px, ${y * 256 - top}px)`;
        }
      }
      stale.forEach(img => img.remove());
      pin.hidden = !marker;
      if (marker) {
        const p = project(marker);
        pin.style.left = `${width / 2 + (wrap(p.x - center.x + .5) - .5) * size()}px`;
        pin.style.top = `${p.y * size() - top}px`;
      }
    }
    function pan(dx, dy) {
      center = offset(dx, dy);
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(render);
    }
    function scale(delta) {
      zoom = clamp(zoom + delta, 1, 19);
      render();
    }
    function choose({x, y}) {
      pick({lat: Math.atan(Math.sinh(Math.PI * (1 - 2 * y))) * 180 / Math.PI, lon: x * 360 - 180});
    }
    const [plus, minus] = map.querySelectorAll('button');
    plus.onclick = () => scale(1);
    minus.onclick = () => scale(-1);
    let lastWheel = -Infinity;
    surface.addEventListener('wheel', event => {
      if (!event.deltaY) return;
      event.preventDefault();
      if (event.timeStamp - lastWheel < 90) return;
      lastWheel = event.timeStamp;
      const rect = surface.getBoundingClientRect();
      const dx = event.clientX - rect.left - rect.width / 2, dy = event.clientY - rect.top - rect.height / 2;
      center = offset(dx, dy);
      zoom = clamp(zoom - Math.sign(event.deltaY), 1, 19);
      center = offset(-dx, -dy);
      render();
    }, {passive:false});
    surface.onkeydown = event => {
      const actions = {ArrowLeft: () => pan(-60, 0), ArrowRight: () => pan(60, 0), ArrowUp: () => pan(0, -60), ArrowDown: () => pan(0, 60), '+': () => scale(1), '-': () => scale(-1), Enter: () => choose(center)};
      if (Object.hasOwn(actions, event.key)) {
        event.preventDefault();
        actions[event.key]();
      }
    };
    surface.onpointerdown = e => {
      if (!e.isPrimary || e.button !== 0) return;
      surface.setPointerCapture(e.pointerId);
      drag = {x: e.clientX, y: e.clientY, moved: false};
    };
    surface.onpointermove = e => {
      if (!drag || !e.isPrimary) return;
      const dx = drag.x - e.clientX, dy = drag.y - e.clientY;
      if (!drag.moved && Math.hypot(dx, dy) < 4) return;
      drag = {x: e.clientX, y: e.clientY, moved: true};
      pan(dx, dy);
    };
    surface.onpointerup = e => {
      if (!drag || !e.isPrimary) return;
      const rect = surface.getBoundingClientRect();
      if (!drag.moved) choose(offset(e.clientX - rect.left - rect.width / 2, e.clientY - rect.top - rect.height / 2));
      drag = null;
    };
    surface.onlostpointercapture = () => { drag = null; };
    const observer = new ResizeObserver(render);
    observer.observe(surface);
    render();
    return {
      mark(p) { marker = p; render(); },
      center(p) { center = project(p); zoom = Math.max(zoom, 14); render(); },
      dispose() { observer.disconnect(); cancelAnimationFrame(frame); }
    };
  }
  window.InkwellLocations = { mount, settings };
})();
