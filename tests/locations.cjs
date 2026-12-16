// CHROMIUM_PATH=/usr/bin/chromium node tests/locations.cjs
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require('playwright');

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH });
  try {
    const page = await browser.newPage({viewport: {width: 420, height: 820}});
    page.setDefaultTimeout(3000);
    const requests = [], errors = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.route('**/*', route => {
      const url = route.request().url();
      if (url === 'https://test.invalid/') return route.fulfill({contentType: 'text/html', body: `<!doctype html>
        <form><label>Location<input name="location"></label><div id="slot"></div></form><section></section>`});
      requests.push(url);
      return route.fulfill({contentType: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"/>'});
    });
    await page.goto('https://test.invalid/');
    await page.addStyleTag({path: path.resolve(__dirname, '../ui/locations.css')});
    await page.addScriptTag({path: path.resolve(__dirname, '../ui/locations.js')});
    await page.evaluate(() => {
      window.calls = [];
      window.__TAURI__ = {core: {invoke: async (command, args) => {
        if (command === 'draft_clipboard') { window.copied = args.text; return; }
        calls.push({command, args});
        if (window.offline) throw Error('Offline');
        if (window.delay) return new Promise(resolve => { window.finishLookup = resolve; });
        return [{label: args.query ? 'Paris, France' : 'Map address', lat: 48.85, lon: 2.35}];
      }}};
      window.field = document.querySelector('input');
      window.openForm = seed => { window.controller = InkwellLocations.mount(document.querySelector('#slot'), field, seed); };
      window.submits = 0;
      document.querySelector('form').onsubmit = e => { e.preventDefault(); submits++; };
      InkwellLocations.settings(document.querySelector('section'));
      openForm();
    });
    const button = name => page.getByRole('button', {name, exact: true});
    const field = page.locator('[name=location]');
    const point = () => page.evaluate(() => controller.coordinates());
    const option = name => page.getByRole('option', {name, exact:true});
    assert.equal(await page.getByRole('option').count(), 0);
    await field.focus();
    const p95 = await page.evaluate(() => {
      const timings = [];
      for (let i = 0; i < 100; i++) {
        const start = performance.now();
        field.value = i % 2 ? 'tea' : 'te';
        field.dispatchEvent(new Event('input', {bubbles: true}));
        if (document.querySelector('.iw-choices').innerText !== 'Teams') throw Error('Missing local result');
        timings.push(performance.now() - start);
      }
      return timings.sort((a, b) => a - b)[94];
    });
    console.log(`Local input to suggestion layout p95: ${p95.toFixed(2)} ms`);
    assert.ok(p95 < 20);
    await field.press('ArrowDown'); await field.press('Enter');
    assert.equal(await field.inputValue(), 'Teams');
    assert.equal(await button('Search Photon').count(), 0);
    await page.locator('textarea').fill('My office\nRemote');
    await button('Save presets').click();
    await field.fill('my');
    await option('My office').click();
    await page.evaluate(() => openForm({lat: 0, lon: 0}));
    assert.deepEqual(await point(), {lat: 0, lon: 0});
    await field.fill('Paris');
    assert.equal(await point(), null);
    assert.deepEqual(requests, []);
    assert.deepEqual(await page.evaluate(() => calls), []);
    await option('Paris, France').click();
    assert.deepEqual(await point(), {lat: 48.85, lon: 2.35});
    await field.fill('Par');
    await option('Paris, France').click();
    assert.deepEqual(await page.evaluate(() => calls), [{command: 'geocode', args: {query: 'Paris', lat: null, lon: null}}]);
    await button('Hide map').waitFor();
    await page.waitForFunction(() => document.querySelector('.iw-tiles img')?.naturalWidth === 256);
    assert.ok(requests.length && requests.every(url => url.startsWith('https://tile.openstreetmap.org/')));
    await page.locator('.iw-surface').hover();
    await page.mouse.wheel(0, -120);
    await page.waitForFunction(() => document.querySelector('.iw-tiles img')?.src.includes('/16/'));
    assert.match(await page.locator('.iw-tiles img').first().getAttribute('src'), /\/16\//);
    const surface = page.locator('.iw-surface');
    const {x, y} = await surface.boundingBox();
    await page.mouse.move(x + 120, y + 100);
    await page.mouse.down();
    await page.mouse.move(x + 170, y + 100, {steps: 5});
    await page.mouse.up();
    assert.equal(await page.evaluate(() => calls.length), 1);
    await surface.click();
    assert.ok((await point()).lon < 2.35);
    assert.deepEqual(await page.evaluate(() => calls[1].args), {query: null, ...await point()});
    assert.equal(await field.inputValue(), 'Map address');
    await page.evaluate(() => { window.offline = true; });
    await surface.click({position: {x: 120, y: 100}});
    assert.match(await field.inputValue(), /^\d+\.\d{6}, \d+\.\d{6}$/);
    await page.evaluate(() => { window.offline = false; window.delay = true; });
    await surface.click();
    await field.fill('Manual edit');
    await page.evaluate(() => { finishLookup([{label: 'Stale'}]); });
    assert.equal(await field.inputValue(), 'Manual edit');
    assert.equal(await point(), null);
    await field.fill('43.45, -79.77');
    assert.deepEqual(await point(), {lat:43.45,lon:-79.77});
    await button('Copy coordinates').click();
    assert.equal(await page.evaluate(() => window.copied), '43.450000, -79.770000');
    await page.evaluate(() => controller.dispose());
    assert.equal(await page.locator('#slot > *').count(), 0);
    assert.equal(await page.evaluate(() => submits), 0);
    assert.deepEqual(errors, []);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
