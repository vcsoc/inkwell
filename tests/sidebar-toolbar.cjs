// Run with Playwright installed: CHROMIUM_PATH=/usr/bin/chromium node tests/sidebar-toolbar.cjs
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const path = require('node:path');
const { app } = require('../src-tauri/tauri.conf.json');

(async () => {
  const mime = { '.html': 'text/html', '.css': 'text/css', '.js': 'text/javascript' };
  const server = http.createServer(async (request, response) => {
    const file = request.url === '/' ? 'index.html' : request.url.slice(1);
    if (!/^[\w.-]+$/.test(file) || !mime[path.extname(file)]) return response.writeHead(404).end();
    try {
      const content = await fs.readFile(path.resolve(__dirname, '../ui', file));
      response.writeHead(200, { 'Content-Type': mime[path.extname(file)], 'Content-Security-Policy': app.security.csp }).end(content);
    } catch { response.writeHead(404).end(); }
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  let browser;
  try {
    browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH, args: ['--disable-gpu'] });
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.addInitScript(() => {
      window.fixture = { messages: [], starts: 0, job: null };
      window.__TAURI__ = { core: { Channel: class {}, invoke: async (command, args) => {
        const f = window.fixture;
        switch (command) {
          case 'plugin:app|version': return '1.2.3';
          case 'open_external_link': f.external = args.url; return;
          case 'gmail_account': {
            const { action, email, uid } = args.request;
            const saved = f.google ||= [];
            if (action === 'list') return saved.slice();
            if (action === 'remove') return f.google = saved.filter(x => x !== email);
            if (action === 'add') { saved.push(email); f.profile = args.request; }
            if (action === 'send') { f.sent = args.request.message; return { sent: true }; }
            if (uid) return { text: `Private ${email}` };
            return { smtp: !!args.request.settings?.smtp, total: 1, validity: 8, rows: [{ uid: 1, from: 'Fixture', subject: email, date: 'Today' }] };
          }
          case 'folders': return [
            { key: 'inbox', label: 'Inbox' },
            { key: 'local-91', label: 'Projects', account: 'Local folders' },
            { key: 'local-92', label: 'Research/Notes', account: 'Local folders', parent: 'local-91' },
            { key: 'remote:371', label: 'Projects / Receipts', account: 'work@example.test', unread: 17 },
            { key: 'remote:5', label: 'Projects', account: 'work@example.test', unread: 3 },
            { key: 'remote:8', label: 'Inbox', account: 'work@example.test', role: 'inbox', unread: 5486 },
            { key: 'remote:92', label: 'Projects/Receipts', account: 'other@example.test' },
          ];
          case 'classification_settings': {
            const defaults = { engine: 'qwen', prompt: 'Sort mail.', conditions: ['deadlines', 'jobs', 'offers', 'spam', 'other'] };
            if (args.command === 'save') f.settings = args.input;
            if (args.command === 'reset') f.settings = defaults;
            return f.settings || defaults;
          }
          case 'assistant_categories': {
            if (args.command === 'start') {
              f.channel = args.progress;
              f.channel.onmessage({ stage: 'Classifying with Laya' });
              f.channel.onmessage({ group: 'Urgent', row: { id: 2, identity: 'fixture-2', subject: 'Classified 2', date: '2026-01-02', sender: 'Friend' } });
              return { total: 2, running: true, analyzed: 0, groups: ['Urgent', 'Opportunities', 'Advertisements', 'Junk', 'Other'].map(name => ({ name, rows: [] })) };
            }
            const rows = f.analyzed ? [1, 2].map(id => ({ id, identity: `fixture-${id}`, subject: `Classified ${id}`, sender: 'Fixture <mail@example.test>', date: `2026-01-0${id}` })) : [];
            return { total: 2, running: false, analyzed: rows.length, groups: ['Urgent', 'Opportunities', 'Advertisements', 'Junk', 'Other'].map(name => ({ name, rows: name === 'Urgent' ? rows : [] })) };
          }
          case 'assistant_control': {
            const assistant = f.assistant ||= { enabled: false, setup: false, jobs: [], unsubscribed: { 'sender@example.test': 1767312000 } };
            if (args.command === 'enable') assistant.enabled = true;
            if (args.command === 'start') assistant.jobs = args.ids.map(id => ({ id, title: `Newsletter ${id}`, state: 'running', log: ['Review started.'] }));
            if (args.command === 'stop') assistant.jobs.find(j => j.id === args.job).state = 'stopped';
            if (args.command === 'stop_all') assistant.jobs.forEach(j => { j.state = 'stopped'; });
            return structuredClone(assistant);
          }
          case 'dashboard': return { time: 1800000000, mail: { total: 855, unread: 123, starred: 22, days: Array.from({ length: 14 }, (_, i) => ({ day: `2026-03-${10+i}`, amount: 12+i, unread: i })) }, rules: [{ name: 'Receipts', enabled: true, running: true, last_run: 1800000000, matched: 7, changed: 6, failed: 0, pending: 1 }], process: { id: 42, memory: 32768, threads: [{ id: '42', name: 'outlook-sync', state: 'Sleeping' }] }, sync: null, history: [{ time: 1800000000, pages: 4, errors: 0, added: 8 }], classifier: 'Idle', assistant: { enabled: true, active: 0, confirmed: 2 } };
          case 'run_mail_rules': args.progress.onmessage([2,4]); f.progress = document.querySelector('#rule-progress').position; f.run = args; return { matched: 4, changed: 4, failed: 0, errors: [] };
          case 'manage_mail_rules':
            if (args.command === 'save') f.rules = [{ ...args.rule, id: 1, revision: 1 }];
            if (args.command === 'delete') f.rules = [];
            return f.rules || [];
          case 'mark_folder_read': f.markedFolder = args.folder; return { changed: 4, failed: 0, errors: [] };
          case 'messages': {
            f.messages.push(args);
            if (args.filters.threaded) return { rows: [{ id: 3, subject: 'Re: Topic', sender: 'Friend <friend@example.test>', outlook_account: 'work@example.test', date: '2026-01-01', thread: 'subject:topic', thread_count: 3, thread_unread: 1 }], more: false };
            if (args.filters.thread) return { rows: [3, 2, 1].map(id => ({ id, subject: 'Topic', sender: 'Friend <friend@example.test>', outlook_account: 'work@example.test', date: '2026-01-01' })), more: false };
            if (!f.paginate) return { rows: [], more: false };
            const count = args.offset ? 3 : 50;
            return { rows: Array.from({ length: count }, (_, i) => ({ id: 1 + args.offset + i, outlook_account: 'work@example.test', sender: i === 1 ? 'Other <other@example.test>' : 'Fixture <sender@example.test>', subject: `Message ${1 + args.offset + i}`, date: i === 2 ? '2026-01-05' : '2026-01-01' })), more: !args.offset };
          }
          case 'cached_folder_placements': return args.id === 371 ? [['local-92', 'Notes', 9]] : [];
          case 'message': return { subject: `Message ${args.id}`, sender: 'Fixture', recipient: 'test', body: 'Sample' };
          case 'apply_outlook_mail':
            f.bulk = args.action;
            if (args.progress) {
              args.progress.onmessage([1, 1]);
              await new Promise(resolve => { f.finishDelete = resolve; });
            }
            return { items: f.bulk.ids.map(id => ({ id, status: 'synchronized' })) };
          case 'inbox_job_status': return f.job;
          case 'start_inbox_job':
            f.starts++;
            if (f.reject) throw 'Could not start Outlook sync.';
            return (f.job = { running: true, manual: true, pages: 0, inserted: 0, errors: [] });
          default: return [];
        }
      } } };
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const button = (name) => page.getByRole('button', { name, exact: true });
    const folders = page.getByRole('navigation', { name: 'Mail folders' });
    const folder = (name) => folders.getByRole('button', { name, exact: true });
    const local = folders.getByRole('group', { name: 'Local folders', exact: true });
    const work = folders.getByRole('group', { name: 'work@example.test', exact: true });
    const other = folders.getByRole('group', { name: 'other@example.test', exact: true });
    const within = (group, name) => group.getByRole('button', { name, exact: true });
    const waitFolder = (key) => page.waitForFunction((id) => window.fixture.messages.at(-1)?.folder === id, key);
    const section = (label) => page.locator('#workspace-heading .section-label, #folders .section-label').filter({ hasText: label });

    await waitFolder('inbox');
    for (const [label, hidden, toggle] of [
      ['Workspace', button('Calendar'), 'Workspace'],
      ['Mail folders', within(folders.getByRole('group', { name: 'Mail folders', exact: true }), 'Inbox'), 'Mail folders'],
      ['Local folders', folder('Notes'), 'Local folders'],
      ['work@example.test', within(work, 'Receipts'), 'work@example.test'],
    ]) {
      await section(label).dblclick();
      await hidden.waitFor({ state: 'hidden' });
      await button(`Expand ${toggle}`).press('Enter');
      await hidden.waitFor();
    }
    await within(local, 'Collapse Projects subfolders').click();
    await folder('Notes').waitFor({ state: 'hidden' });
    await within(local, 'Expand Projects subfolders').click();
    await folder('Notes').click();
    await waitFolder('local-92');
    assert.equal(await folder('Notes').getAttribute('aria-current'), 'true');
    const workInbox = within(work, 'Inbox');
    assert.equal(await work.getByRole('button', { name: 'Inbox', exact: true }).locator('.glyph-inbox').count(), 1);
    assert.equal(await workInbox.locator('.folder-count').textContent(), '5486');
    const unread = page.getByRole('navigation', { name: 'Unread folders', exact: true });
    assert.equal(await unread.getByRole('button', { name: 'Receipts', exact: true }).count(), 1);
    assert.equal(await unread.getByRole('button', { name: 'Notes', exact: true }).count(), 0);
    await workInbox.click({ button: 'right' });
    await page.getByRole('menu', { name: 'Folder actions' }).getByRole('menuitem', { name: 'Properties' }).click();
    await page.getByRole('dialog', { name: 'Folder Properties' }).getByRole('button', { name: 'Close' }).click();
    const sidebar = page.locator('#workspace-sidebar');
    const oldWidth = (await sidebar.boundingBox()).width;
    const splitter = page.getByRole('separator', { name: 'Resize sidebar' });
    const edge = await splitter.boundingBox();
    await page.mouse.move(edge.x + 3, 440);
    await page.mouse.down();
    await page.mouse.move(edge.x + 53, 440, { steps: 5 });
    await page.mouse.up();
    const newWidth = (await sidebar.boundingBox()).width;
    assert.ok(newWidth >= oldWidth + 45);
    await page.reload();
    await workInbox.waitFor();
    assert.equal((await sidebar.boundingBox()).width, newWidth);
    assert.equal(await folders.evaluate((el) => getComputedStyle(el).backgroundColor), 'rgb(37, 37, 38)');
    const projects = within(work, 'Projects');
    await projects.click();
    await waitFolder('remote:5');
    assert.equal(await projects.locator('.folder-count').textContent(), '3');
    await within(work, 'Collapse Projects subfolders').click();
    assert.equal(await projects.locator('.folder-count-rollup').textContent(), '20');
    await within(work, 'Receipts').waitFor({ state: 'hidden' });
    await within(other, 'Receipts').click();
    await waitFolder('remote:92');
    await button('Refresh').click();
    const discloseWork = within(work, 'Expand Projects subfolders');
    await discloseWork.waitFor();
    const brand = page.locator('.brand-cell');
    const expandedBrand = await brand.boundingBox();
    await button('Collapse sidebar').click();
    assert.deepEqual(await brand.boundingBox(), expandedBrand);
    await workInbox.hover();
    assert.match(await page.getByRole('tooltip').textContent(), /Inbox/);
    await discloseWork.click();
    const receipts = within(work, 'Receipts');
    await receipts.click();
    await waitFolder('remote:371');
    assert.equal(await receipts.getAttribute('aria-current'), 'true');
    assert.equal(await receipts.locator('.nav-label').isVisible(), false);
    await page.setViewportSize({ width: 390, height: 740 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 390);
    await page.setViewportSize({ width: 1280, height: 800 });

    await page.locator('#search').focus();
    for (const control of ['Search', 'Clear', 'Compose', 'Refresh']) {
      assert.equal(await button(control).locator('svg[aria-hidden=true]').count(), 1);
      assert.ok(await button(control).getAttribute('title'));
    }
    assert.equal(await page.locator('#sync-inbox svg').count(), 1);
    assert.equal(await page.locator('#sync-inbox').getAttribute('aria-label'), 'Sync this Outlook folder');
    const sort = page.getByLabel('Mail order');
    const newest = await page.locator('#mail-sort path').getAttribute('d');
    await sort.selectOption('oldest');
    await page.waitForFunction(() => window.fixture.messages.at(-1)?.filters.oldest);
    assert.notEqual(await page.locator('#mail-sort path').getAttribute('d'), newest);
    await button('Calendar').click();
    for (const control of ['Search', 'Compose', 'Sync Outlook folders', 'Refresh']) assert.ok(await button(control).isVisible());
    assert.equal(await sort.isVisible(), false);
    await button('Mail').click();
    assert.equal(await sort.inputValue(), 'oldest');
    await page.locator('#search').focus();
    await button('Clear').click();
    await page.waitForFunction(() => !window.fixture.messages.at(-1)?.filters.oldest);
    assert.equal(await page.locator('#mail-sort path').getAttribute('d'), newest);

    const wordmark = button('Inkwell: Sync Outlook folders');
    const sync = page.locator('#sync-inbox');
    assert.match(await wordmark.getAttribute('title'), /Double-click/);
    await wordmark.click();
    assert.equal(await page.evaluate(() => window.fixture.starts), 0);
    await wordmark.dblclick();
    await page.getByText(/Syncing Outlook folders:/).waitFor();
    assert.equal(await wordmark.isDisabled(), true);
    assert.equal(await sync.isDisabled(), true);
    await sync.dispatchEvent('click');
    await wordmark.dispatchEvent('dblclick');
    assert.equal(await page.evaluate(() => window.fixture.starts), 1);
    await page.evaluate(() => Object.assign(window.fixture.job, { running: false, errors: ['Outlook access denied.'] }));
    await page.getByText(/Outlook folders sync incomplete:.*Outlook access denied/).waitFor();
    await page.evaluate(() => { window.fixture.reject = true; });
    await wordmark.press('Space');
    await page.getByText('Could not start Outlook sync.').waitFor();
    assert.equal(await sync.isEnabled(), true);
    await sync.click();
    await page.waitForFunction(() => window.fixture.starts === 3);
    await page.evaluate(() => { window.fixture.paginate = true; });
    await folder('Inbox').first().click();
    await page.locator('.mail-row').nth(49).waitFor();
    assert.equal(await page.locator('.mail-row').count(), 50);
    await page.locator('#index').evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await page.locator('.mail-row').nth(52).waitFor();
    assert.equal(await page.locator('.mail-row').count(), 53);
    await page.locator('.mail-row').last().dispatchEvent('contextmenu', { clientX: 450, clientY: 530, button: 2 });
    await page.getByRole('menu', { name: 'Message actions' }).waitFor();
    await page.keyboard.press('Escape');
    const rows = page.locator('.mail-row');
    assert.equal(await rows.nth(0).locator('.unsubscribe-pill').textContent(), 'Unsubscribed');
    assert.equal(await rows.nth(1).locator('.unsubscribe-pill').count(), 0);
    assert.equal(await rows.nth(2).locator('.unsubscribe-pill.received-later').count(), 1);
    const bulk = page.getByRole('group', { name: 'Selected messages' });
    await rows.nth(48).click();
    await rows.nth(51).click({ modifiers: ['Shift'] });
    await bulk.getByText('4 selected').waitFor();
    await rows.nth(50).click({ modifiers: ['Control'] });
    await bulk.getByText('3 selected').waitFor();
    await bulk.getByRole('button', { name: 'Archive' }).click();
    await bulk.waitFor({ state: 'hidden' });
    assert.deepEqual(await page.evaluate(() => window.fixture.bulk), { action: 'archive', ids: [49, 50, 52] });
    await rows.nth(0).click({ modifiers: ['Control'] });
    await rows.nth(3).click({ modifiers: ['Control'] });
    await rows.nth(3).click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Mark as junk' }).click();
    await bulk.waitFor({ state: 'hidden' });
    assert.deepEqual(await page.evaluate(() => window.fixture.bulk), { action: 'junk', ids: [1, 4] });
    await rows.nth(4).click({ modifiers: ['Control'] });
    await rows.nth(1).click({ modifiers: ['Shift'] });
    page.once('dialog', dialog => dialog.accept());
    await bulk.getByRole('button', { name: 'Delete' }).click();
    await page.getByText('Deleting: 1/4 processed · 1 confirmed').waitFor();
    assert.equal(await page.locator('#delete-meter progress').evaluate(el => el.value / el.max), .25);
    await page.evaluate(() => window.fixture.finishDelete());
    await bulk.waitFor({ state: 'hidden' });
    assert.deepEqual(await page.evaluate(() => window.fixture.bulk), { action: 'trash', ids: [2, 3, 4, 5] });
    await rows.nth(0).click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Find all from sender' }).click();
    await page.waitForFunction(() => window.fixture.messages.at(-1).search === 'from:sender@example.test' && window.fixture.messages.at(-1).scope === 'all');
    await page.locator('#open-settings').click();
    await page.getByRole('tabpanel', { name: 'About' }).getByText('Version 1.2.3').waitFor();
    await page.locator('#about-github').click();
    await page.waitForFunction(() => window.fixture.external === 'https://github.com/vcsoc');
    await page.getByRole('tab', { name: 'Appearance' }).click();
    await page.getByRole('tabpanel', { name: 'Appearance' }).getByLabel('Theme preset').waitFor();
    await page.getByRole('tab', { name: 'Plugins' }).click();
    await button('Open Inkwell Assistant').click();
    await button('Enable assistant').click();
    await button('Disable assistant').waitFor();
    await page.getByLabel('Classification model').selectOption('laya');
    await page.getByLabel('System prompt').fill('Prefer deadlines.');
    await page.getByLabel('Urgent', { exact: true }).fill('Unpaid bills');
    page.once('dialog', d => d.accept());
    await button('Save settings').click();
    await page.getByText('Classification settings saved.').waitFor();
    assert.equal(await page.evaluate(() => window.fixture.settings.conditions[0]), 'Unpaid bills');
    await button('Inbox groups').click();
    await button('Analyze inbox').click();
    await page.getByText('1 of 2 analyzed').waitFor();
    await page.getByText('Urgent · 1').waitFor();
    await page.evaluate(() => { window.fixture.analyzed = true; window.fixture.channel.onmessage({ finished: true }); });
    await page.getByText('Urgent · 2').waitFor();
    assert.equal(await page.locator('.assistant-category').count(), 5);
    await button('Unread only').click();
    assert.equal(await page.locator('.assistant-category .subject').count(), 0);
    await button('Unread only').click();
    await page.selectOption('#group-time', 'today');
    assert.equal(await page.locator('.assistant-category .subject').count(), 0);
    await page.selectOption('#group-time', 'all');
    assert.deepEqual(await page.locator('.assistant-category .subject').allTextContents(), ['Classified 2', 'Classified 1']);
    await rows.first().click();
    await page.locator('#reader h2').waitFor();
    await button('Switch to board view').click();
    const modelBox = await page.getByRole('group', { name: 'Assistant tools' }).getByRole('button', { name: 'Settings', exact: true }).boundingBox();
    const analyzeBox = await button('Analyze inbox').boundingBox();
    const progressBox = await page.locator('#analysis-progress').boundingBox();
    const boardBox = await page.locator('#rows').boundingBox();
    assert.equal(modelBox.y, analyzeBox.y);
    assert.ok(progressBox.y >= analyzeBox.y + analyzeBox.height && progressBox.y - analyzeBox.y - analyzeBox.height <= 8);
    assert.ok(boardBox.y - progressBox.y - progressBox.height <= 10);
    assert.equal(progressBox.width, boardBox.width);
    assert.equal(await button('Change category').count(), 0);
    const source = page.locator('[data-name=Urgent] .mail-row').first();
    await source.dragTo(page.locator('[data-name=Opportunities] summary'));
    const moved = page.locator('[data-name=Opportunities] .mail-row');
    await moved.waitFor();
    assert.equal(await moved.evaluate(el => getComputedStyle(el).borderBottomWidth), '0px');
    const dateBox = await moved.locator('.date').boundingBox();
    const icons = await page.locator('[data-name=Opportunities] .mail-row-actions').boundingBox();
    assert.ok(Math.abs(dateBox.y + dateBox.height - icons.y - icons.height) < 3);
    await moved.click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Change category' }).click();
    await page.locator('#category-choice').selectOption('Advertisements');
    await page.locator('#category-remember').check();
    await button('Apply correction').click();
    await page.locator('[data-name=Advertisements] .mail-row').click();
    const preview = page.getByRole('dialog', { name: 'Email preview' });
    assert.equal(await preview.getAttribute('data-mode'), 'drawer');
    assert.equal((await preview.boundingBox()).width, 860);
    await preview.getByRole('button', { name: 'Close', exact: true }).click();
    await page.locator('#open-settings').click();
    await page.getByRole('tab', { name: 'Reader' }).click();
    await page.locator('#board-reader-mode').selectOption('modal');
    await button('Close').click();
    await page.locator('[data-name=Advertisements] .mail-row').click();
    assert.equal(await preview.getAttribute('data-mode'), 'modal');
    await page.keyboard.press('Escape');
    await button('Switch to list view').click();
    await page.getByRole('group', { name: 'Assistant tools' }).getByRole('button', { name: 'Settings', exact: true }).click();
    page.once('dialog', d => d.accept());
    await button('Reset to defaults').click();
    await page.getByText('Defaults restored.').waitFor();
    assert.equal(await page.getByLabel('System prompt').inputValue(), 'Sort mail.');
    await button('Mail').click();
    await rows.nth(0).click({ modifiers: ['Control'] });
    await rows.nth(2).click({ modifiers: ['Control'] });
    await rows.nth(0).click({ button: 'right' });
    page.once('dialog', dialog => dialog.accept());
    await page.getByRole('menuitem', { name: 'Unsubscribe', exact: true }).click();
    await page.getByText('Newsletter 3').waitFor();
    await button('Stop').first().click();
    await page.waitForFunction(() => window.fixture.assistant.jobs.filter(j => j.state === 'stopped').length === 1);
    await button('Stop all').click();
    await page.waitForFunction(() => window.fixture.assistant.jobs.every(j => j.state === 'stopped'));
    await button('Mail').click();
    await page.locator('#open-settings').click();
    await page.getByRole('tab', { name: 'Email rules' }).click();
    await button('New rule').click();
    await page.getByLabel('Rule name').fill('Receipts');
    await page.getByLabel('Contains', { exact: true }).fill('Invoice');
    await page.getByLabel('Destination', { exact: true }).selectOption('371');
    await button('Save rule').click();
    page.once('dialog', d => d.accept());
    await button('Run this rule').click();
    await page.waitForFunction(() => window.fixture.run?.ruleId === 1);
    assert.equal(await page.evaluate(() => window.fixture.progress), .5);
    await button('Close').click();
    await workInbox.click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Run rules now' }).click();
    assert.equal(await page.locator('#rule-folder').inputValue(), 'remote:8');
    page.once('dialog', d => d.accept());
    await button('Run rules now').click();
    await page.waitForFunction(() => window.fixture.run?.folder === 'remote:8' && window.fixture.run.subfolders && window.fixture.run.ruleId === null);
    await button('Disable').click();
    await button('Enable').waitFor();
    await button('Edit').click();
    await page.getByLabel('Rule name').fill('Edited rule');
    await button('Save rule').click();
    await page.getByText('Edited rule', { exact: true }).waitFor();
    page.once('dialog', dialog => dialog.accept());
    await page.getByRole('tabpanel', { name: 'Email rules' }).getByRole('button', { name: 'Delete' }).click();
    await page.getByText('No email rules yet.').waitFor();
    await button('Close').click();
    await workInbox.click({ button: 'right' });
    page.once('dialog', dialog => dialog.accept());
    await page.getByRole('menuitem', { name: 'Mark all as read' }).click();
    await page.waitForFunction(() => window.fixture.markedFolder === 'remote:8');
    await button('Group by subject').click();
    await button('3 messages · 1 unread').waitFor();
    await rows.first().click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Create rule' }).click();
    await page.locator('#rule-form').waitFor();
    assert.equal(await page.getByLabel('Rule name').inputValue(), 'From Friend');
    assert.equal(await page.locator('#rule-form [name=account]').inputValue(), 'work@example.test');
    assert.equal(await page.locator('#rule-form [name=field]').inputValue(), 'sender');
    assert.equal(await page.locator('#rule-form [name=pattern]').inputValue(), 'friend@example.test');
    await button('Close').click();
    await rows.first().click({ modifiers: ['Control'] });
    await bulk.getByText('3 selected').waitFor();
    page.once('dialog', dialog => { assert.match(dialog.message(), /3 messages/); return dialog.accept(); });
    await bulk.getByRole('button', { name: 'Delete' }).click();
    await page.waitForFunction(() => window.fixture.bulk.ids.length === 3 && window.fixture.bulk.action === 'trash');
    assert.deepEqual(await page.evaluate(() => window.fixture.bulk.ids), [3, 2, 1]);
    await page.evaluate(() => window.fixture.finishDelete());
    await bulk.waitFor({ state: 'hidden' });
    await button('3 messages · 1 unread').click();
    await rows.nth(2).click();
    await bulk.getByText('3 selected').waitFor();
    assert.equal(await page.locator('.mail-row[aria-pressed=true]').count(), 3);
    await page.reload();
    await button('3 messages · 1 unread').waitFor();
    assert.equal(await button('Group by subject').getAttribute('aria-pressed'), 'true');
    await button('Individual messages').click();
    await page.waitForFunction(() => window.fixture.messages.at(-1).filters.threaded === false);
    const group = page.locator('#group-by');
    for (const value of ['sender-asc', 'sender-desc', 'timeline']) {
      await group.click();
      await page.waitForFunction(mode => window.fixture.messages.at(-1).filters.grouping === mode, value);
    }
    await page.reload();
    await page.waitForFunction(() => window.fixture.messages.at(-1)?.filters.grouping === 'timeline');
    assert.deepEqual(await page.evaluate(() => {
      const now = new Date(2026, 11, 17, 13);
      return ['2026-12-17','2026-12-14','2026-12-02','2026-11-28','2026-08-15'].map(d => timelineLabel(d, now));
    }), ['Today', 'This week', 'This month', 'Last month', 'Older']);
    assert.match(await page.evaluate(() => formatDate(new Date().toISOString())), /^Today, /);
    await group.click();
    await page.waitForFunction(() => window.fixture.messages.at(-1)?.filters.grouping === 'none');
    await page.evaluate(() => { window.fixture.paginate = true; });
    await group.click();
    const header = page.locator('.mail-group-heading').first();
    await header.click();
    assert.equal(await page.locator('.mail-row').first().isVisible(), false);
    await header.click();
    await page.locator('.mail-row').first().waitFor();
    assert.match(await page.locator('#workspace-clock').textContent(), /^[A-Z][a-z]{2}, [A-Z][a-z]{2} \d{2}, \d{2}:\d{2}$/);
    await page.locator('#search').focus();
    assert.equal(await page.locator('#mail-filters').isVisible(), true);
    await page.locator('#search').blur();
    assert.equal(await page.locator('#mail-filters').isVisible(), false);
    await button('Overview').click();
    await page.getByText('outlook-sync', { exact: true }).waitFor();
    assert.equal(await page.locator('.admin-grid svg').count(), 2);
    assert.equal(await page.locator('.admin-wide tbody tr').count(), 1);
    await button('Inkwell Assistant').click();
    await page.locator('#start-page').click();
    await page.reload();
    await page.locator('#assistant-page').waitFor();
    await button('Mail').click();
    await workInbox.click();
    await page.locator('#start-page').click();
    await page.reload();
    await page.waitForFunction(() => document.querySelector('#start-page').getAttribute('aria-pressed') === 'true');
    assert.equal(await page.evaluate(() => localStorage.getItem('inkwell.home')), 'remote:8');
    await button('Switch accounts').click();
    for (const address of ['first@gmail.com', 'second@gmail.com']) {
      await button('+ Add Gmail').click();
      await page.getByLabel('Gmail address').fill(address);
      await page.getByLabel('Google app password').fill('aaaa bbbb cccc dddd');
      await button('Connect Gmail').click();
      await page.locator('#gmail-rows button').click();
      await page.locator('#gmail-reader').filter({ hasText: `Private ${address}` }).waitFor();
    }
    await button('+ Other provider').click();
    assert.ok((await button('Back to workspace').boundingBox()).height < 50);
    await page.locator('#gmail-form [name=address]').fill('custom@example.test');
    await page.locator('#gmail-form [name=secret]').fill(' long password with spaces and punctuation ! ');
    await page.selectOption('#incoming [name=protocol]', 'pop3');
    assert.equal(await page.inputValue('#incoming [name=port]'), '995');
    await page.fill('#incoming [name=host]', 'mail.example.test');
    await page.check('#gmail-form [name=outgoing]');
    await page.fill('#gmail-form [name=smtpHost]', 'mail.example.test');
    await button('Connect account').click();
    await page.locator('#smtp-compose').click();
    assert.equal(await page.evaluate(() => window.fixture.profile.settings.smtp.password), ' long password with spaces and punctuation ! ');
    await page.fill('#smtp-form [name=recipient]', 'test@example.test');
    await page.fill('#smtp-form textarea', 'Fixture only');
    await button('Send').click();
    await page.waitForFunction(() => window.fixture.sent?.body === 'Fixture only');
    await button('first@gmail.com').click();
    assert.equal(await page.locator('#gmail-reader').textContent(), '');
    await button('Back to workspace').click();
    assert.equal(await page.locator('#title').textContent(), 'Inbox');
    assert.deepEqual(errors, []);
    console.log('Sidebar and toolbar passed: nested IDs, disclosures, icon rail, sort/reset, Outlook sync and failures.');
  } finally {
    if (browser) await browser.close();
    await new Promise((resolve) => server.close(resolve));
  }
})().catch((error) => { console.error(error); process.exitCode = 1; });
