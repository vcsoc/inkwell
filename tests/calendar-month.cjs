// Run with Playwright installed: CHROMIUM_PATH=/usr/bin/chromium node tests/calendar-month.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const { chromium } = require('playwright');

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH });
  try {
    const page = await browser.newPage({ viewport: { width: 1100, height: 820 }, timezoneId: 'America/Toronto' });
    page.setDefaultTimeout(4000);
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    const read = (file) => fs.readFile(path.resolve(__dirname, '../ui', file), 'utf8');
    const files = new Set(['index.html', 'app.js', 'calendar.js', 'drafts.js', 'mail-preview.js', 'meeting.js', 'theme-files.js', 'theme.js', 'style.css', 'calendar-workspace.css', 'waypoint.css']);
    const contentTypes = { '.html': 'text/html', '.css': 'text/css', '.js': 'text/javascript' };
    const csp = require('../src-tauri/tauri.conf.json').app.security.csp;
    await page.route('http://calendar.test/**', async (route) => {
      const file = new URL(route.request().url()).pathname.slice(1) || 'index.html';
      if (!files.has(file)) return route.fulfill({ status: 404 });
      await route.fulfill({ body: await read(file), contentType: contentTypes[path.extname(file)], headers: { 'Content-Security-Policy': csp } });
    });
    await page.clock.setFixedTime(new Date('2026-03-12T16:00:00Z'));
    await page.addInitScript(() => {
      const base = { location: '', notes: '', all_day: true, editable: true, calendar_id: 'local' };
      const calendars = [
        { id: 'local', name: 'Personal / local', visible_by_default: true },
        { id: 'outlook:2', name: 'Team calendar', account: 'work@example.test', visible_by_default: true },
        { id: 'outlook:3', name: 'Conference calendar', account: 'work@example.test', visible_by_default: false },
      ];
      window.calendarCalls = [];
      let events = [
        { ...base, id: 1, title: 'Spring break', start: '2026-03-05', end: '2026-03-11' },
        { ...base, id: 2, title: 'Overlap', start: '2026-03-06', end: '2026-03-08', editable: false, calendar_id: 'outlook:2', color: '#123456' },
        { ...base, id: 3, title: 'Overnight', start: '2026-03-06T23:00:00-05:00', end: '2026-03-07T01:00:00-05:00', all_day: false },
        { ...base, id: 4, title: 'Exclusive boundary', start: '2026-03-06', end: '2026-03-07' },
        { ...base, id: 5, title: 'Hidden single', start: '2026-03-06', end: '2026-03-07' },
        ...['17', '24'].map((day) => ({ ...base, id: -9, title: 'Weekly lesson',
          start: `2026-03-${day}`, end: `2026-03-${Number(day) + 1}`,
          series_start: '2026-03-10', series_end: '2026-03-11', recurrence: { frequency: 'weekly', interval: 1, count: 3, weekdays: [] },
        })),
      ];
      window.__TAURI__ = { core: { invoke: async (name, args) => {
        if (name === 'events' || name === 'export_calendar') window.calendarCalls.push([name, args ?? null]);
        if (name === 'events') {
          if (window.deferEvents) await new Promise((resolve) => { window.resolveEvents = resolve; });
          return { calendars, events };
        }
        if (name === 'export_calendar') return true;
        if (name === 'delete_local_event') {
          window.deleted = args;
          if (window.failDelete || (args.id === -9 && (args.prior.start !== '2026-03-10' || args.prior.end !== '2026-03-11'))) throw 'Event changed on the server.';
          events = events.filter((event) => event.id !== args.id);
        }
        if (name === 'save_local_event') {
          window.saved = args;
          events = events.concat({ ...base, id: 6, ...args.fields });
          return 6;
        }
        if (name === 'messages') return { rows: [], more: false };
        if (name === 'inbox_job_status') return null;
        return [];
      } } };
    });
    await page.goto('http://calendar.test/');
    await page.getByRole('button', { name: 'Calendar', exact: true }).click();
    const chip = (title) => page.locator('.calendar-month .calendar-chip').filter({ hasText: title });
    const date = (day) => page.locator(`.calendar-month [data-date="2026-03-${day}"]`);
    const cell = (day) => date(day).locator('..');
    const menu = page.getByRole('menu', { name: 'Calendar actions' });
    const item = (name) => menu.getByRole('menuitem', { name });
    const dialog = page.locator('#event-dialog');
    const field = (name) => dialog.locator(`[name="${name}"]`);
    const cancel = () => dialog.locator('#cancel-event').click();
    const views = page.getByRole('group', { name: 'Calendar view' });
    const viewButton = (name) => views.getByRole('button', { name, exact: true });
    const calendarToggle = page.getByRole('button', { name: 'Calendars', exact: true });
    const calendars = page.getByRole('group', { name: 'Visible calendars' });
    const local = calendars.getByRole('checkbox', { name: 'Personal / local' });
    const team = calendars.getByRole('checkbox', { name: /Team calendar/ });
    const conference = calendars.getByRole('checkbox', { name: /Conference calendar/ });
    const color = (locator, property) => locator.evaluate((el, name) => getComputedStyle(el)[name], property);
    const spring = chip('Spring break');
    await spring.nth(1).waitFor();
    assert.equal(await spring.count(), 2);
    assert.equal(await chip('Overnight').count(), 1);
    assert.equal(await chip('Exclusive boundary').count(), 0); // Crowded single days retain the overflow action.
    assert.equal(await page.locator('.calendar-more').textContent(), '+2 more');
    assert.equal(await chip('Overlap').count(), 1); // The Sunday exclusive end does not create another week segment.
    assert.equal(await spring.first().evaluate((el) => getComputedStyle(el).borderEndEndRadius), '0px');
    assert.equal(await spring.last().evaluate((el) => getComputedStyle(el).borderStartStartRadius), '0px');
    const rect1 = await spring.first().boundingBox(), rect2 = await spring.last().boundingBox();
    const unit = (await cell('05').boundingBox()).width;
    assert.ok(rect1.width > unit * 2.8 && rect2.width > unit * 2.8, 'Each week has one chip spanning three columns');
    assert.notEqual(rect1.y, (await chip('Overlap').boundingBox()).y, 'Overlapping segments occupy separate lanes');
    assert.notEqual(rect1.y, (await chip('Overnight').boundingBox()).y, 'Three overlapping spanning events stay visible');
    assert.equal(await viewButton('Month').getAttribute('aria-pressed'), 'true');
    for (const name of ['Month', 'Week', 'Day', 'Agenda']) assert.equal(await viewButton(name).locator('svg').count(), 1);
    await calendarToggle.click();
    assert.equal(await calendars.getByRole('checkbox').count(), 3);
    assert.equal(await local.isChecked(), true);
    assert.equal(await conference.isChecked(), false, 'Include a cached calendar without events');
    const swatch = (check) => check.locator('..').locator('.calendar-swatch');
    const localColor = await color(swatch(local), 'backgroundColor');
    const teamColor = await color(swatch(team), 'backgroundColor');
    assert.equal(new Set([localColor, teamColor, await color(swatch(conference), 'backgroundColor')]).size, 3);
    assert.equal(await color(spring.first(), 'borderInlineStartColor'), localColor);
    assert.equal(await color(chip('Overlap'), 'borderInlineStartColor'), teamColor, 'Calendar stripe survives a custom event fill');
    const calls = await page.evaluate(() => window.calendarCalls.length);
    await team.uncheck();
    await conference.check();
    assert.equal(await chip('Overlap').count(), 0);
    assert.equal(await spring.count(), 2);
    assert.equal(await page.evaluate(() => window.calendarCalls.length), calls, 'Visibility is display-only');
    await page.keyboard.press('Escape');
    await calendars.waitFor({ state: 'hidden' });
    await page.getByRole('button', { name: 'Export calendar' }).click();
    await page.getByText('Calendar exported.').waitFor();
    assert.deepEqual(await page.evaluate(() => window.calendarCalls.at(-1)), ['export_calendar', null]);
    await page.reload();
    await page.getByRole('button', { name: 'Calendar', exact: true }).click();
    await spring.nth(1).waitFor();
    await calendarToggle.click();
    assert.equal(await team.isChecked(), false);
    assert.equal(await conference.isChecked(), true);
    await team.check();
    await conference.uncheck();
    await local.uncheck();
    assert.equal(await spring.count(), 0);
    await page.keyboard.press('Escape');
    await page.getByLabel('Go to date').fill('2026-03-06');
    for (const name of ['Week', 'Day', 'Agenda']) {
      await viewButton(name).click();
      assert.equal(await viewButton(name).getAttribute('aria-pressed'), 'true');
      const event = name === 'Agenda'
        ? page.locator('.calendar-event-record').filter({ hasText: 'Overlap' }).first()
        : page.locator('.calendar-timeline .calendar-chip').filter({ hasText: 'Overlap' }).first();
      await event.waitFor();
      assert.equal(await color(event, 'borderInlineStartColor'), teamColor);
      assert.equal(await page.locator('.calendar-surface').getByText('Spring break').count(), 0);
    }
    await calendarToggle.click();
    await local.check();
    await page.keyboard.press('Escape');
    await viewButton('Month').click();
    await spring.nth(1).waitFor();

    async function drag(from, to, onDates = false, beforeRelease = async () => {}) {
      const point = async (day) => {
        const box = await (onDates ? date(day) : cell(day)).boundingBox();
        return { x: box.x + box.width / 2, y: box.y + box.height - (onDates ? box.height / 2 : 4) };
      };
      const start = await point(from), end = await point(to);
      await page.mouse.move(start.x, start.y);
      await page.mouse.down();
      await page.mouse.move(end.x, end.y, { steps: 8 });
      assert.equal(await page.locator('.calendar-drag-range').count(), Math.abs(Number(to) - Number(from)) + 1);
      await beforeRelease();
      await page.mouse.up();
      await dialog.waitFor();
      assert.equal(await page.locator('.calendar-drag-range').count(), 0);
    }
    async function dates(start, end) {
      assert.equal(await field('all_day').isChecked(), true);
      assert.equal(await field('start').inputValue(), `2026-03-${start}`);
      assert.equal(await field('end').inputValue(), `2026-03-${end}`);
    }
    await drag('06', '09'); // Week boundary and spring-forward DST transition.
    await dates('06', '10');
    await cancel();
    await drag('09', '06', true);
    await dates('06', '10');
    await field('title').fill('Dragged event');
    await dialog.locator('button[type="submit"]').click();
    await chip('Dragged event').nth(1).waitFor();
    const saved = await page.evaluate(() => window.saved.fields);
    assert.deepEqual([saved.start, saved.end, saved.all_day], ['2026-03-06', '2026-03-10', true]);

    await cell('17').click({ button: 'right', position: { x: 5, y: 8 } });
    assert.deepEqual(await menu.getByRole('menuitem').allTextContents(), ['Add event', 'Go to day']);
    await page.keyboard.press('Enter');
    await dialog.waitFor();
    await dates('17', '18');
    await cancel();
    await date('17').focus();
    await page.keyboard.press('Shift+F10');
    await menu.waitFor();
    await page.keyboard.press('End');
    assert.equal(await item('Go to day').evaluate((el) => el === document.activeElement), true);
    await page.keyboard.press('ArrowDown');
    assert.equal(await item('Add event').evaluate((el) => el === document.activeElement), true);
    await page.keyboard.press('Escape');
    await menu.waitFor({ state: 'detached' });
    assert.equal(await date('17').evaluate((el) => el === document.activeElement), true);
    await page.keyboard.press('Shift+F10');
    await page.keyboard.press('Tab');
    await menu.waitFor({ state: 'detached' });
    assert.equal(await date('18').evaluate((el) => el === document.activeElement), true);

    await chip('Overlap').click({ button: 'right' });
    assert.deepEqual(await menu.getByRole('menuitem').allTextContents(), ['View event', 'Copy event', 'Duplicate as personal event', 'Go to day']);
    await item('View event').click();
    await page.locator('.calendar-details[open]').getByRole('heading', { name: 'Overlap' }).waitFor();
    await page.locator('.calendar-details').getByRole('button', { name: 'Close' }).click();
    await spring.first().click({ button: 'right' });
    await item('Edit event').click();
    assert.equal(await field('title').inputValue(), 'Spring break');
    await cancel();
    await spring.first().click({ button: 'right' });
    await page.getByRole('heading', { name: 'March 2026' }).click();
    await menu.waitFor({ state: 'detached' });
    await page.evaluate(() => { window.failDelete = true; });
    await spring.first().click({ button: 'right' });
    page.once('dialog', (prompt) => prompt.accept());
    await item('Delete event').click();
    await page.getByText('Event changed on the server.').waitFor();
    assert.equal(await spring.count(), 2);
    await page.evaluate(() => { window.failDelete = false; });
    await spring.first().click({ button: 'right' });
    page.once('dialog', (prompt) => prompt.accept());
    await item('Delete event').click();
    await spring.first().waitFor({ state: 'detached' });
    await chip('Dragged event').first().waitFor();
    const deleted = await page.evaluate(() => window.deleted);
    assert.deepEqual([deleted.id, deleted.prior.title, deleted.prior.end], [1, 'Spring break', '2026-03-11']);
    const weekly = chip('Weekly lesson');
    assert.equal(await weekly.count(), 2);
    await weekly.last().click({ button: 'right' });
    assert.deepEqual(await menu.getByRole('menuitem').allTextContents(), ['View event', 'Edit series', 'Copy event', 'Duplicate as personal event', 'Delete series', 'Go to day']);
    await item('View event').click();
    const details = page.locator('.calendar-details[open]');
    await details.getByText('Personal calendar', { exact: true }).waitFor();
    await details.getByText('Repeats every week', { exact: true }).waitFor();
    await details.getByRole('button', { name: 'Close' }).click();
    await weekly.last().click({ button: 'right' });
    await item('Edit series').click();
    await dates('10', '11');
    await cancel();
    await weekly.last().click({ button: 'right' });
    let confirmation;
    page.once('dialog', (prompt) => { confirmation = prompt.message(); return prompt.dismiss(); });
    await item('Delete series').click();
    assert.equal(confirmation, 'Delete this entire series?');
    assert.equal(await weekly.count(), 2);
    assert.equal(await page.evaluate(() => window.deleted.id), 1);
    await weekly.last().click({ button: 'right' });
    page.once('dialog', (prompt) => prompt.accept());
    await item('Delete series').click();
    await weekly.first().waitFor({ state: 'detached' });
    const seriesDeletion = await page.evaluate(() => window.deleted);
    assert.deepEqual([seriesDeletion.id, seriesDeletion.prior.start, seriesDeletion.prior.end, seriesDeletion.prior.recurrence.frequency],
      [-9, '2026-03-10', '2026-03-11', 'weekly']);
    await chip('Dragged event').first().waitFor();
    const dragged = await chip('Dragged event').first().boundingBox();
    const saturday = await cell('07').boundingBox();
    await page.mouse.click(saturday.x + saturday.width / 2, dragged.y + dragged.height / 2, { button: 'right' });
    await item('Go to day').click();
    assert.equal(await viewButton('Day').getAttribute('aria-pressed'), 'true');
    assert.equal(await page.getByLabel('Go to date').inputValue(), '2026-03-07');

    await page.evaluate(() => { window.deferEvents = true; });
    await viewButton('Month').click();
    await drag('07', '08', true, async () => {
      await page.evaluate(() => { window.deferEvents = false; window.resolveEvents(); });
      await page.getByText('Loading calendar...').waitFor({ state: 'hidden' });
      assert.equal(await page.locator('.calendar-drag-range').count(), 2);
    });
    await dates('07', '09');
    await cancel();
    await chip('Dragged event').nth(1).waitFor();
    await page.setViewportSize({ width: 390, height: 750 });
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await date('07').click({ button: 'right' });
    await menu.waitFor();
    const mobileMenu = await menu.boundingBox();
    assert.ok(mobileMenu.x >= 0 && mobileMenu.x + mobileMenu.width <= 390);
    assert.ok(mobileMenu.y >= 0 && mobileMenu.y + mobileMenu.height <= 750);
    await page.keyboard.press('Escape');
    await calendarToggle.click();
    const mobileCalendars = await calendars.boundingBox();
    assert.ok(mobileCalendars.x >= 0 && mobileCalendars.x + mobileCalendars.width <= 390);
    assert.ok(mobileCalendars.y >= 0 && mobileCalendars.y + mobileCalendars.height <= 750);
    await page.keyboard.press('Escape');
    await date('07').click();
    assert.equal(await viewButton('Day').getAttribute('aria-pressed'), 'true');
    assert.deepEqual(errors, []);
    console.log('Calendar filters, view icons, month drag, week segments, and context menu passed.');
  } finally { await browser.close(); }
})().catch((error) => { console.error(error); process.exitCode = 1; });
