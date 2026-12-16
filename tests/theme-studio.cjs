// Run with Playwright installed: node tests/theme-studio.cjs
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const path = require('node:path');

(async () => {
  const files = { '/locations.js': ['locations.js', 'text/javascript'], '/locations.css': ['locations.css', 'text/css'], '/mail-menus.js': ['mail-menus.js', 'text/javascript'], '/mail-menus.css': ['mail-menus.css', 'text/css'], '/meeting.js': ['meeting.js', 'text/javascript'], '/': ['index.html', 'text/html'], '/style.css': ['style.css', 'text/css'], '/calendar-workspace.css': ['calendar-workspace.css', 'text/css'],
    '/waypoint.css': ['waypoint.css', 'text/css'], '/app.js': ['app.js', 'text/javascript'], '/mail-preview.js': ['mail-preview.js', 'text/javascript'],
    '/theme-files.js': ['theme-files.js', 'text/javascript'], '/theme.js': ['theme.js', 'text/javascript'], '/drafts.js': ['drafts.js', 'text/javascript'], '/calendar.js': ['calendar.js', 'text/javascript'] };
  const server = http.createServer(async (request, response) => {
    const item = files[request.url];
    if (!item) { response.writeHead(404).end(); return; }
    response.setHeader('Content-Type', item[1]);
    response.setHeader('Content-Security-Policy', require('../src-tauri/tauri.conf.json').app.security.csp);
    response.end(await fs.readFile(path.resolve(__dirname, '../ui', item[0])));
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  let browser;
  try {
    browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH, args: ['--disable-gpu'] });
    const page = await browser.newPage({ viewport: { width: 1280, height: 850 } });
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.addInitScript(() => {
      let contacts = [], events = [];
      window.__TAURI__ = { core: { invoke: async (name, args) => {
        if (name === 'save_draft') { window.draftFixture = args; return { id: 10, key: args.key, revision: (args.expected?.revision || 0) + 1 }; }
        if (name === 'start_inbox_job') { window.fixtureSync = true; return { running: true, manual: true, pages: 0, inserted: 0, errors: [] }; }
        if (name === 'inbox_job_status') return window.fixtureSync ? { running: !window.fixtureSyncDone, manual: true, pages: 20, inserted: 111, errors: [] } : null;
        if (name === 'recent_sent_addresses') return [['Sent Person <sent@example.test>', '', '']];
        if (name === 'open_external_link') { window.openedLink = args.url; return; }
        if (name === 'draft_clipboard') { if (args?.text) window.copied = args.text; return 'Clipboard fixture'; }
        if (name === 'translate_draft') return 'Texte de test';
        if (name === 'delete_plain_draft') { window.deletedDraft = args.expected; return; }
        if (name === 'apply_outlook_mail') { if (args.action.action === 'set_read') { window.readFixture = args.action; await new Promise(resolve => { window.completeRead = resolve; }); } else { window.quickFixture = args.action; } return { items: [{ status: 'synchronized' }] }; }
        if (name === 'load_outlook_html') { window.hydratedMessage = args.id; return '<p><strong>Restored formatted message</strong></p><img src="https://images.example.test/2.gif">'; }
        if (name === 'message') return {
          subject: args.id === 1 ? 'Fixture message' : args.id === 2 ? 'Second message' : 'Plain fixture', sender: 'Fixture Sender <sender@example.test>',
          recipient: 'you@example.test', date: '2026-01-01', body: args.id === 2 ? '[Merchant]<https://na01.safelinks.protection.outlook.com/?url=https%3A%2F%2Fmerchant.example.test%2F&token=' + 'x'.repeat(240) + '>' : 'Fixture notes',
          html_body: args.id !== 1 ? null : `<table><tr><td width="120" height="100" background="https://images.example.test/cell.gif">Item</td></tr></table><p><strong>Formatted fixture</strong><img src="https://images.example.test/${args.id}.gif" alt="Fixture image"
            srcset="https://images.example.test/blocked-srcset.gif 2x" style="background:url(https://images.example.test/blocked-style.gif)"></p>
            <img src="http://images.example.test/blocked-http.gif"><iframe src="https://images.example.test/blocked-frame"></iframe>
            <form><input autofocus></form><a href="https://images.example.test/review?x=1">Link label</a><a href="javascript:alert(1)">Unsafe</a>`,
          allow_remote_images: localStorage.getItem('fixture-images-' + args.id) === 'true',
        };
        if (name === 'set_remote_images') {
          if (window.failImageSave) throw 'Could not save image choice.';
          localStorage.setItem('fixture-images-' + args.id, String(args.allow));
          return;
        }
        if (name === 'events') return events;
        if (name === 'export_calendar') return true;
        if (name === 'save_local_event') { window.eventFixture = args; events = [{ id: -1, editable: true, ...args.fields }]; return -1; }
        if (name === 'delete_local_event') { events = []; return; }
        if (name === 'contacts') return contacts;
        if (name === 'set_contact_avatar') { contacts = contacts.map((row) => row.id === args.id ? { ...row, avatar: args.avatar } : row); window.avatarFixture = args.avatar; return; }
        if (name === 'save_contact') { contacts = [{ id: 1, ...args.fields }]; return 1; }
        if (name === 'delete_contact') { contacts = []; return; }
        if (name === 'folders') return [{ key: 'inbox', label: 'Inbox' }];
        if (name === 'workspace_results') return { contacts: [{ title: 'Contact result', detail: 'fixture@example.test', target: '1' }], events: [{ title: 'Calendar result', detail: 'Library', target: '2026-01-03' }], folders: [{ title: 'Inbox folder', detail: '', target: 'inbox' }] };
        if (name === 'messages') { window.searchFixture = args; return { rows: [{ id: 1, subject: 'Fixture message', sender: 'Fixture Sender <sender@example.test>', date: '2026-01-01', has_attachments: true, in_junk: window.quickFixture?.action === 'junk', unread: true, outlook_account: 'you@example.test' }, { id: 2, subject: 'Second message', sender: 'sender@example.test', date: '2026-01-01', unread: true, outlook_account: 'you@example.test' }, { id: 3, subject: 'Plain fixture', sender: 'test@example.test', date: '2026-01-01' }], more: false }; }
        if (name === 'export_theme') { window.exportFixture = args; return true; }
        return [];
      } } };
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    assert.equal(await page.title(), 'inkwell\u00ae');
    assert.equal(await page.evaluate(() => getComputedStyle(document.documentElement).fontSize), '15px');
    assert.deepEqual(await page.evaluate(() => window.InkwellMeeting.detect('https://meet.google.com/abc-defg-hij\nPasscode: fixture').map(x => [x.name, x.id, x.passcode])), [['Google Meet', 'abc-defg-hij', 'fixture']]);
    assert.equal(await page.locator('.wordmark').textContent(), 'inkwell\u00ae');
    const color = (name) => page.evaluate((n) => getComputedStyle(document.documentElement).getPropertyValue('--' + n).trim(), name);
    assert.equal(await color('background'), 'oklch(1 0 0)');
    assert.equal(await color('brand-hexagon'), '#13a3b2');
    const button = (name) => page.getByRole('button', { name, exact: true });
    await button('Theme Studio').click();
    await page.getByLabel('Theme preset').selectOption({ label: 'Waypoint Dark' });
    assert.equal(await color('background'), 'oklch(0.248 0 0)');
    assert.equal(await color('sidebar'), 'oklch(0.187 0 0)');
    await page.getByLabel('Canvas', { exact: true }).fill('#202840');
    assert.equal(await color('background'), '#202840');
    await button('Mail').click();
    assert.equal(await color('background'), 'oklch(1 0 0)');
    await button('Theme Studio').click();
    await page.getByLabel('Import a theme').setInputFiles({ name: 'fixture.yaml', mimeType: 'application/yaml',
      buffer: Buffer.from('version: 1\ntheme:\n  name: "Test studio"\n  background: "#223344"\n  headings: "serif"\n  sidebar_font_size: 18\n') });
    await page.getByText('Imported as a preview.', { exact: false }).waitFor();
    assert.equal(await color('background'), '#223344');
    assert.equal(await color('sidebar-size'), '18px');
    await button('Save theme').click();
    await button('Apply Test studio').waitFor();
    assert.equal(await page.locator('.saved-theme-preview').count(), 1);
    assert.equal(await button('Apply Test studio').locator('svg').count(), 1);
    assert.equal(await button('Delete Test studio').locator('svg').count(), 1);
    await page.reload();
    assert.equal(await color('background'), '#223344');
    await button('Theme Studio').click();
    await page.getByLabel('Export format').selectOption('json');
    await button('Export theme').click();
    await page.getByText('Theme exported.', { exact: true }).waitFor();
    const exported = await page.evaluate(() => window.exportFixture);
    assert.equal(JSON.parse(exported.contents).theme.heading, 'serif');
    assert.equal(JSON.parse(exported.contents).theme.background, '#223344');
    await button('Delete Test studio').click();
    assert.equal(await color('background'), '#223344');
    await button('Reset to Waypoint').click();
    assert.equal(await color('background'), 'oklch(1 0 0)');
    await page.setViewportSize({ width: 390, height: 740 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 390);
    if (process.env.THEME_SCREENSHOT) await page.screenshot({ path: process.env.THEME_SCREENSHOT });
    await page.setViewportSize({ width: 1280, height: 850 });
    await button('Contacts').click();
    await button('New contact').click();
    await page.getByLabel('Name', { exact: true }).fill('Fixture Contact');
    await page.getByLabel('Email', { exact: true }).fill('contact@example.test');
    await button('Save contact').click();
    await page.getByRole('heading', { name: 'Fixture Contact' }).waitFor();
    assert.equal(await page.locator('.people-card').count(), 1);
    const card = page.locator('.people-card');
    assert.ok((await card.boundingBox()).height >= 310);
    await card.locator('input[type=file]').setInputFiles({ name: 'avatar.png', mimeType: 'image/png', buffer: Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAE0lEQVR4nGNkaGDACpiwCw9WCQBqCACQJ5at+QAAAABJRU5ErkJggg==', 'base64') });
    await card.locator('.people-avatar img').waitFor();
    assert.match(await page.evaluate(() => window.avatarFixture), /^data:image\/jpeg;base64,/);
    await button('Remove photo').click();
    await card.locator('.people-avatar img').waitFor({ state: 'detached' });
    await card.evaluate((el) => {
      const canvas = document.createElement('canvas'); canvas.width = canvas.height = 8;
      const bytes = atob(canvas.toDataURL('image/png').split(',')[1]);
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([Uint8Array.from(bytes, (char) => char.charCodeAt(0))], 'dropped.png', { type: 'image/png' }));
      el.dispatchEvent(new DragEvent('drop', { bubbles: true, dataTransfer }));
    });
    await card.locator('.people-avatar img').waitFor();
    assert.equal(await button('Jump to contacts: F').isEnabled(), true);
    await page.getByLabel('Find a person').fill('not found');
    await page.getByText('No matching contacts.').waitFor();
    await page.getByLabel('Find a person').clear();
    await button('Compose to contact').click();
    assert.equal(await page.locator('#draft-dialog').getByLabel('To', { exact: true }).inputValue(), 'contact@example.test');
    await button('Close').click();
    await button('Edit').click();
    await page.locator('#contact-dialog').getByLabel('Notes', { exact: true }).fill('Fixture note');
    await button('Save contact').click();
    await page.getByText('Fixture note', { exact: true }).waitFor();
    page.once('dialog', (dialog) => dialog.accept());
    await button('Delete').click();
    await page.getByText('Fixture Contact', { exact: true }).waitFor({ state: 'detached' });
    await button('Mail').click();
    await button('Collapse sidebar').click();
    assert.equal(await page.locator('#workspace-sidebar').isVisible(), true);
    assert.equal(await page.locator('.wordmark').isVisible(), true);
    for (const control of await page.locator('#workspace-sidebar .nav-item').all()) {
      assert.equal(await control.locator('.nav-label').isVisible(), false);
      assert.equal(await control.locator('.nav-icon').isVisible(), true);
      assert.equal(await control.getAttribute('title'), await control.getAttribute('aria-label'));
      const row = await control.boundingBox(), icon = await control.locator('.nav-icon').boundingBox();
      assert.ok(Math.abs((row.x + row.width / 2) - (icon.x + icon.width / 2)) < 2);
    }
    await button('Inbox').click();
    assert.equal(await button('Inbox').getAttribute('aria-current'), 'true');
    await button('Expand sidebar').click();
    await button('Sync Outlook folders').click();
    await page.getByText('Syncing Outlook folders:', { exact: false }).waitFor();
    assert.equal(await page.locator('.masthead #sync-status').count(), 0);
    const notice = await page.locator('#sync-notice').boundingBox();
    const sidePane = await page.locator('#workspace-sidebar').boundingBox();
    assert.ok(Math.abs(notice.x - sidePane.width) < 1);
    assert.equal(Math.round(notice.y + notice.height), page.viewportSize().height);
    assert.equal(await page.locator('.wordmark-name').evaluate((el) => getComputedStyle(el, '::after').height), '2px');
    const liveMark = page.locator('.wordmark-name');
    const animation = () => liveMark.evaluate((el) => getComputedStyle(el).animationName);
    assert.equal(await animation(), 'brand-gradient');
    const position = await liveMark.evaluate((el) => getComputedStyle(el).backgroundPosition);
    await page.waitForFunction((initial) => getComputedStyle(document.querySelector('.wordmark-name')).backgroundPosition !== initial, position);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    assert.equal(await animation(), 'none');
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.locator('#search').focus();
    await page.getByLabel('Unread', { exact: true }).check();
    await page.evaluate(() => { window.fixtureSyncDone = true; });
    await page.getByText('Outlook folders sync pass complete: 20 pages scanned, 111 messages added.', { exact: true }).waitFor();
    const logo = page.locator('.wordmark-name');
    assert.equal(await logo.evaluate((el) => getComputedStyle(el, '::after').content), 'none');
    assert.equal(await page.locator('.wordmark-name').evaluate((el) => getComputedStyle(el).animationName), 'none');
    await page.locator('#search').focus();
    await page.getByLabel('Mail order').selectOption('oldest');
    await page.waitForFunction(() => window.searchFixture?.filters?.unread && window.searchFixture.filters.oldest);
    await page.locator('#search').focus();
    await button('Clear').click();
    await page.waitForFunction(() => !window.searchFixture?.filters?.unread && !window.searchFixture.filters.oldest);
    assert.equal(await page.locator('.masthead #search').count(), 1);
    await page.getByLabel('Search scope').selectOption('workspace');
    await page.getByLabel('Search workspace', { exact: true }).fill('fixture');
    await button('Search').click();
    for (const title of ['Contact result', 'Calendar result', 'Inbox folder']) await page.getByText(title, { exact: true }).waitFor();
    await page.waitForFunction(() => window.searchFixture?.search === 'fixture' && window.searchFixture.scope === 'all');
    await page.locator('.search-hit').filter({ hasText: 'Calendar result' }).click();
    assert.equal(await button('Day').getAttribute('aria-pressed'), 'true');
    await button('Mail').click();
    await page.getByLabel('Search workspace', { exact: true }).fill('tag:work');
    await page.getByLabel('Search scope', { exact: true }).selectOption('subfolders');
    await button('Search').click();
    await page.waitForFunction(() => window.searchFixture?.search === 'tag:work' && window.searchFixture.scope === 'subfolders');
    await page.locator('.mail-row').first().click();
    await button('Create event from email').click();
    assert.equal(await page.getByLabel('Title', { exact: true }).inputValue(), 'Fixture message');
    await page.locator('#cancel-event').click();
    await button('Compose').click();
    await page.waitForFunction(() => [...document.querySelector('#draft-to-addresses').options].some((option) => option.value === 'sent@example.test'));
    assert.equal(await page.locator('#draft-cc-addresses option').count(), 1);
    assert.equal(await page.locator('#draft-bcc-addresses option').count(), 1);
    await page.locator('#draft-dialog').getByLabel('Subject', { exact: true }).fill('Draft smoke');
    await page.getByText('Draft saved locally.', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => window.draftFixture.fields.subject), 'Draft smoke');
    await page.locator('#draft-dialog').getByLabel('Message', { exact: true }).fill('Second version');
    await page.waitForFunction(() => window.draftFixture.fields.body === 'Second version' && window.draftFixture.expected?.revision === 1);
    await page.getByText('Draft saved locally.', { exact: true }).waitFor();
    const body = page.locator('#draft-dialog').getByLabel('Message', { exact: true });
    await body.evaluate((el) => { el.focus(); el.select(); });
    await body.dispatchEvent('contextmenu', { clientX: 250, clientY: 250 });
    await page.getByLabel('Translate selection').selectOption('fr');
    assert.equal(await body.inputValue(), 'Texte de test');
    await page.once('dialog', (dialog) => dialog.accept());
    await button('Delete draft').click();
    await page.waitForFunction(() => window.deletedDraft?.id === 10);
    await button('Calendar').click();
    await page.locator('.calendar-month').waitFor();
    const bounds = await page.locator('.calendar-workspace').boundingBox();
    assert.ok(bounds.width > 900 && bounds.height > 700);
    await button('Next month').click();
    for (const view of ['Week', 'Day']) {
      await button(view).click();
      await page.locator('.calendar-timeline').waitFor();
    }
    for (const view of ['Agenda', 'Month']) await button(view).click();
    await button('Today').click();
    await button('New event').click();
    await page.getByLabel('Title', { exact: true }).fill('Calendar smoke');
    await button('Save event').click();
    await button('Export calendar').click();
    await page.getByText('Calendar exported.', { exact: true }).waitFor();
    const eventChip = () => page.getByRole('button', { name: /^Calendar smoke \|/ });
    await eventChip().click();
    await page.getByRole('heading', { name: 'Calendar smoke' }).waitFor();
    await button('Edit event').click();
    await page.getByLabel('Location', { exact: true }).fill('Library');
    await button('Save event').click();
    await eventChip().click();
    await page.getByText('Library', { exact: false }).waitFor();
    page.once('dialog', (dialog) => dialog.accept());
    await button('Edit event').click();
    await button('Delete event').click();
    await eventChip().waitFor({ state: 'detached' });
    await button('New event').click();
    await page.getByLabel('Title', { exact: true }).fill('Weekly smoke');
    const repeats = page.getByLabel('Repeats', { exact: true });
    assert.deepEqual(await repeats.locator('option').allTextContents(), ['Does not repeat', 'Daily', 'Weekly', 'Monthly', 'Yearly']);
    await repeats.selectOption('weekly');
    await page.getByLabel('Repeat interval').fill('2');
    await page.getByLabel('Maximum occurrences').fill('5');
    await page.getByLabel('Fri', { exact: true }).check();
    await button('Save event').click();
    await page.waitForFunction(() => window.eventFixture.fields.title === 'Weekly smoke');
    const fixture = await page.evaluate(() => window.eventFixture);
    assert.equal(fixture.personal, true);
    assert.deepEqual(fixture.fields.recurrence, { frequency: 'weekly', interval: 2, count: 5, until: null, weekdays: ['FR'] });
    await button('New event').click();
    await page.getByLabel('Title', { exact: true }).fill('Monthly smoke');
    await page.getByLabel('Start hour').selectOption('13');
    await page.getByLabel('Start minute').selectOption('27');
    await page.getByLabel('End hour').selectOption('14');
    await page.getByLabel('End minute').selectOption('36');
    await repeats.selectOption('monthly');
    await page.getByLabel('Day of month', { exact: true }).selectOption('15');
    await page.getByLabel('Monthly pattern').selectOption('weekday');
    await page.getByLabel('Week of month').selectOption('-1');
    await page.getByLabel('Monthly weekday').selectOption('FR');
    await page.locator('#event-form [name=location]').fill('Zoo');
    await page.getByRole('option', { name: 'Zoom', exact:true }).click();
    await button('Save event').click();
    await page.waitForFunction(() => window.eventFixture.fields.title === 'Monthly smoke');
    assert.deepEqual(await page.evaluate(() => {
      const data = window.eventFixture.fields, start = new Date(data.start), end = new Date(data.end);
      return [start.getHours(), start.getMinutes(), end.getHours(), end.getMinutes(), data.recurrence.ordinal, data.recurrence.weekdays, data.location];
    }), [13, 27, 14, 36, -1, ['FR'], 'Zoom']);
    const requested = [];
    await page.route('**://images.example.test/**', async (route) => {
      requested.push({ path: new URL(route.request().url()).pathname, referrer: route.request().headers().referer });
      await route.fulfill({ contentType: 'image/gif', body: Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7', 'base64') });
    });
    const openMail = (subject) => page.locator('.mail-row').filter({ hasText: subject }).click();
    const loadImages = button('Load remote content');
    const blockImages = button('Block remote content');
    const messageImage = page.locator('.message-formatted img');
    await button('Mail').click();
    await openMail('Fixture message');
    await loadImages.waitFor();
    assert.equal(await page.locator('.message-formatted strong').textContent(), 'Formatted fixture');
    assert.equal(await page.locator('.message-formatted :is(iframe, form, [style*="url"], [background], [srcset])').count(), 0);
    assert.equal(await page.locator('.message-formatted a').count(), 1);
    await page.getByText('Link label', { exact: true }).hover();
    await button('Copy link').click();
    assert.equal(await page.evaluate(() => window.copied), 'https://images.example.test/review?x=1');
    assert.equal(await page.evaluate(() => window.openedLink), undefined);
    await page.locator('.link-inspector a').click();
    assert.equal(await page.evaluate(() => window.openedLink), 'https://images.example.test/review?x=1');
    assert.equal(await page.locator('.mail-image-cell').evaluate(cell => cell.style.width), '120px');
    assert.equal(await messageImage.count(), 0);
    await button('Show plain text').click();
    assert.equal(await page.getByText('Fixture notes', { exact: true }).isVisible(), true);
    await button('Show formatted email').click();
    await page.evaluate(() => { window.failImageSave = true; });
    await loadImages.click();
    await page.getByRole('status').filter({ hasText: 'Could not save image choice.' }).waitFor();
    await button('Copy notification').click();
    assert.equal(await page.evaluate(() => window.copied), 'Could not save image choice.');
    await page.locator('.reader-content-status').waitFor({ state: 'hidden' });
    assert.deepEqual(requested, []);
    await page.evaluate(() => { window.failImageSave = false; });
    await loadImages.click();
    await page.waitForFunction(() => document.querySelector('.message-formatted img')?.naturalWidth === 1);
    await page.waitForFunction(() => document.querySelectorAll('.message-formatted img').length === 2 && [...document.querySelectorAll('.message-formatted img')].every(img => img.naturalWidth === 1));
    assert.deepEqual(requested.map(r => r.path).sort(), ['/1.gif', '/cell.gif']);
    assert.equal(await page.locator('.mail-cell-background').count(), 1);
    const footer = page.getByRole('contentinfo', { name: 'Workspace activity' });
    const footerBox = await footer.boundingBox();
    assert.equal(Math.round(footerBox.y + footerBox.height), page.viewportSize().height);
    await openMail('Second message');
    await page.waitForFunction(() => window.readFixture?.ids[0] === 1);
    await page.locator('#reader').getByRole('heading', { name: 'Second message' }).waitFor();
    assert.equal(await page.locator('.reader-sender').textContent(), 'Fixture Sender (sender@example.test) to you@example.test');
    assert.equal(await page.locator('.reader-byline time').count(), 1);
    assert.equal(await page.locator('.message-plain').textContent(), 'Merchant (merchant.example.test)');
    const reply = button('Reply as draft');
    assert.equal(await reply.evaluate(el => getComputedStyle(el).backgroundColor), 'rgba(0, 0, 0, 0)');
    assert.equal(await reply.evaluate(el => getComputedStyle(el).borderTopWidth), '0px');
    await page.locator('[data-message-id="2"]').dispatchEvent('contextmenu', { clientX: 500, clientY: 220, button: 2 });
    await page.getByRole('menuitem', { name: 'Add to contacts' }).click();
    const contact = page.getByRole('dialog', { name: 'New contact' });
    assert.equal(await contact.locator('[name="email"]').inputValue(), 'sender@example.test');
    assert.equal(await contact.locator('[name="name"]').inputValue(), 'Fixture Sender');
    await contact.locator('#cancel-contact').click();
    assert.equal(await page.locator('[data-message-id="1"]').evaluate(el => el.classList.contains('unread')), true);
    await footer.getByText('Marking previous message as read...').waitFor();
    await page.evaluate(() => window.completeRead());
    await footer.getByText('Previous message marked as read.').waitFor();
    assert.equal(await page.locator('[data-message-id="1"]').evaluate(el => el.classList.contains('unread')), false);
    await button('Show formatted email').click();
    await page.getByText('Restored formatted message').waitFor();
    assert.equal(await page.evaluate(() => window.hydratedMessage), 2);
    await loadImages.waitFor();
    assert.equal(await messageImage.count(), 0);
    await page.reload();
    await openMail('Fixture message');
    await blockImages.waitFor();
    await page.waitForFunction(() => document.querySelector('.message-formatted img')?.naturalWidth === 1);
    await blockImages.click();
    await loadImages.waitFor();
    assert.equal(await messageImage.count(), 0);
    await page.reload();
    await openMail('Fixture message');
    await loadImages.waitFor();
    assert.equal(await messageImage.count(), 0);
    assert.ok(requested.every(({ path, referrer }) => ['/1.gif', '/cell.gif'].includes(path) && referrer === undefined));
    const firstCard = page.locator('.mail-card').filter({ hasText: 'Fixture message' });
    await firstCard.getByRole('img', { name: 'Has attachments' }).waitFor();
    const junk = firstCard.getByRole('button', { name: 'Mark as junk' });
    assert.equal(await junk.getAttribute('title'), 'Mark as junk');
    await junk.click();
    await page.waitForFunction(() => window.quickFixture?.action === 'junk');
    const restore = firstCard.getByRole('button', { name: 'Mark as not junk' });
    await restore.waitFor();
    assert.equal(await restore.getAttribute('aria-pressed'), 'true');
    await firstCard.locator('.mail-row').click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Mark as not junk', exact: true }).click();
    await page.waitForFunction(() => window.quickFixture?.action === 'not_junk');
    await junk.waitFor();
    await firstCard.getByRole('button', { name: 'Flag email' }).click();
    await page.waitForFunction(() => window.quickFixture?.action === 'set_flagged' && window.quickFixture.flagged);
    await page.locator('#search').focus();
    await page.getByLabel('Mail from date').fill('2026-01-01');
    await page.getByLabel('Mail to date').fill('2026-01-31');
    await button('Clear from date').click();
    assert.equal(await page.getByLabel('Mail from date').inputValue(), '');
    assert.equal(await page.getByLabel('Mail to date').inputValue(), '2026-01-31');
    await button('Clear to date').click();
    await openMail('Plain fixture');
    await button('Show formatted email').click();
    await page.getByText('Original HTML unavailable. Showing a formatted copy of the text.').waitFor();
    assert.equal(await page.locator('.message-formatted').isVisible(), true);
    await button('Load remote content').click();
    await page.getByText('No supported remote images are available for this message.').waitFor();
    assert.deepEqual(errors, []);
    console.log('Desktop UI smoke passed: Theme Studio, People, search, drafts, Calendar, and per-message remote image controls.');
  } finally {
    await browser?.close();
    server.close();
  }
})().catch((error) => { console.error(error); process.exitCode = 1; });
