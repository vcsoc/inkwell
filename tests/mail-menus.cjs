// CHROMIUM_PATH=/usr/bin/chromium node tests/mail-menus.cjs
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const path = require('node:path');
const { app } = require('../src-tauri/tauri.conf.json');

(async () => {
  const html = '<!doctype html><link rel="stylesheet" href="style.css"><link rel="stylesheet" href="mail-menus.css"><button id="folder">Projects</button><button id="message">An email</button><script src="mail-menus.js"></script>';
  const mime = { 'style.css': 'text/css', 'mail-menus.css': 'text/css', 'mail-menus.js': 'text/javascript' };
  const server = http.createServer(async (request, response) => {
    const file = request.url.slice(1);
    try {
      if (file && !Object.hasOwn(mime, file)) return response.writeHead(404).end();
      response.writeHead(200, { 'Content-Type': mime[file] || 'text/html', 'Content-Security-Policy': app.security.csp })
        .end(file ? await fs.readFile(path.resolve(__dirname, '../ui', file)) : html);
    } catch { response.end(); }
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  let browser;
  try {
    browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH, args: ['--disable-gpu'] });
    const page = await browser.newPage({ viewport: { width: 490, height: 370 } });
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.addInitScript(() => {
      window.calls = [];
      addEventListener('DOMContentLoaded', () => {
        const folder = { key: 'remote:1', label: 'Projects', account: 'mail@example.test', unread: 15 };
        const menus = window.InkwellMailMenus.create({ onFavoritesChange: () => calls.push(`favorite:${menus.isFavorite(folder.key)}`) });
        menus.bindFolder(document.querySelector('#folder'), folder, {
          openTab: () => calls.push('tab'), search: () => calls.push('search'),
          rename: 'The account has not granted folder write authorization.',
          move: ['Inbox', 'Inbox/Saved'].map((label) => ({
            folder: { key: label, label, account: folder.account }, label, run: () => calls.push('move:' + label),
          })),
        });
        menus.bindMessage(document.querySelector('#message'), { unread: true }, {
          reply: () => calls.push('reply'),
          copy: [
            { key: 'q1', label: 'Work/Reports/2026/Q1' },
            { key: 'work', label: 'Work' },
            { key: 'local-child', label: 'Research/Contracts', parent: 'local-root', account: 'Local folders' },
            { key: 'local-root', label: 'Projects', account: 'Local folders' },
            { key: 'deep', label: Array.from({ length: 14 }, (_, i) => 'Level ' + i).join('/') + '/' + 'Long'.repeat(40) },
            ...Array.from({ length: 35 }, (_, i) => ({ key: String(i), label: 'Other ' + i })),
          ].map((folder) => ({ folder, label: folder.label, run: () => calls.push('copy:' + folder.key) })),
          move: [{ label: 'Receipts', run: () => calls.push('receipts') }],
          markRead: () => calls.push('read'),
        });
      });
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const folder = page.getByRole('button', { name: 'Projects' });
    const message = page.getByRole('button', { name: 'An email' });
    const folders = page.getByRole('menu', { name: 'Folder actions' });
    const messages = page.getByRole('menu', { name: 'Message actions' });
    const item = (menu, name) => menu.getByRole('menuitem', { name, exact: true });

    await folder.click({ button: 'right' });
    assert.equal(await folders.getByRole('separator').count(), 4);
    await item(folders, 'Rename').focus();
    assert.equal(await item(folders, 'Rename').getAttribute('aria-disabled'), 'true');
    assert.match(await folders.locator('.mail-menu-explanation').textContent(), /write authorization/);
    await page.keyboard.press('Enter');
    await folders.waitFor();
    await page.keyboard.press('Escape');
    await folders.waitFor({ state: 'hidden' });
    assert(await folder.evaluate((el) => document.activeElement === el));
    await folder.press('Shift+F10');
    await page.keyboard.press('Enter');
    await folders.waitFor({ state: 'hidden' });
    assert.deepEqual(await page.evaluate(() => calls), ['tab']);
    await folder.press('Shift+F10');
    await item(folders, 'Search Messages...').click();
    await folder.press('Shift+F10');
    await folders.getByRole('menuitemcheckbox', { name: 'Favorite Folder' }).click();
    await page.reload();
    await folder.press('Shift+F10');
    assert.equal(await folders.getByRole('menuitemcheckbox', { name: 'Favorite Folder' }).getAttribute('aria-checked'), 'true');
    await item(folders, 'Properties').click();
    const properties = page.getByRole('dialog', { name: 'Folder Properties' });
    assert.match(await properties.textContent(), /mail@example.test.*15/);
    await properties.getByRole('button', { name: 'Close' }).click();
    await properties.waitFor({ state: 'hidden' });

    await message.evaluate((el) => el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 489, clientY: 369 })));
    const clipped = await messages.boundingBox();
    assert(clipped.x >= 5 && clipped.x + clipped.width <= 485 && clipped.y >= 5 && clipped.y + clipped.height <= 365, JSON.stringify(clipped));
    assert.equal(await messages.getByRole('separator').count(), 3);
    await page.keyboard.press('ArrowRight');
    const reply = messages.getByRole('group', { name: 'Quick actions' }).getByRole('menuitem', { name: 'Reply' });
    assert(await reply.evaluate((el) => document.activeElement === el));
    await page.keyboard.press('ArrowDown');
    assert(await item(messages, 'Open').evaluate((el) => document.activeElement === el));
    await item(messages, 'Move To').press('ArrowRight');
    const destination = page.getByRole('menu', { name: 'Move To' });
    await destination.waitFor();
    assert(await item(destination, 'Receipts').evaluate((el) => document.activeElement === el));
    const submenu = await destination.boundingBox();
    assert(submenu.x < clipped.x, 'opens to the left near the viewport edge');
    await page.keyboard.press('ArrowLeft');
    await destination.waitFor({ state: 'hidden' });
    assert(await item(messages, 'Move To').evaluate((el) => document.activeElement === el));
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('Enter');
    await messages.waitFor({ state: 'hidden' });
    await message.press('Shift+F10');
    await page.keyboard.press('Enter');
    assert.deepEqual(await page.evaluate(() => calls), ['receipts', 'read']);
    await message.press('Shift+F10');
    await folder.click();
    await messages.waitFor({ state: 'hidden' });
    const tree = page.getByRole('tree', { name: 'Copy To' });
    const row = (name) => tree.getByRole('treeitem', { name, exact: true });
    const openTree = async () => {
      await message.press('Shift+F10');
      await item(messages, 'Copy To').press('ArrowRight');
      await tree.waitFor();
    };
    await openTree();
    assert.equal(await row('Reports').count(), 0);
    await row('Work').locator('.mail-tree-toggle').click();
    assert.equal(await row('Work').getAttribute('aria-expanded'), 'true');
    await row('Reports').click();
    await row('2026').press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    assert.equal(await row('Q1').getAttribute('aria-level'), '4');
    assert(await row('Q1').evaluate((el) => document.activeElement === el));
    await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('ArrowLeft');
    assert.equal(await row('Q1').count(), 0);
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    await openTree();
    await row('Work').locator('.mail-tree-toggle').click();
    await row('Work').click();
    await openTree();
    await page.keyboard.press('End');
    assert(await tree.evaluate((el) => el.scrollTop > 0 && el.scrollWidth === el.clientWidth && el.getBoundingClientRect().bottom <= innerHeight - 5));
    await page.keyboard.press('Home');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowRight');
    await row('Research').click();
    assert.equal(await row('Contracts').getAttribute('aria-level'), '3');
    await row('Contracts').click();
    assert.deepEqual(await page.evaluate(() => calls.slice(2)), ['copy:q1', 'copy:work', 'copy:local-child']);
    await message.click({ button: 'right' });
    await item(messages, 'Copy To').hover();
    await row('Level 0').click();
    await row('Level 1').focus();
    for (let level = 1; level < 14; level++) {
      await page.keyboard.press('ArrowRight');
      await page.keyboard.press('ArrowRight');
    }
    const leaf = row('Long'.repeat(40));
    assert(await leaf.evaluate((el) => document.activeElement === el && el.getAttribute('aria-level') === '15'));
    assert(await tree.evaluate((el) => {
      const rect = el.getBoundingClientRect();
      const focused = document.activeElement.getBoundingClientRect();
      return el.scrollWidth === el.clientWidth && focused.top >= rect.top && focused.bottom <= rect.bottom;
    }));
    await page.keyboard.press('Space');
    assert.equal(await page.evaluate(() => calls.at(-1)), 'copy:deep');
    await folder.press('Shift+F10');
    await item(folders, 'Move To').press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.getByRole('treeitem', { name: 'Saved' }).click();
    assert.equal(await page.evaluate(() => calls.at(-1)), 'move:Inbox/Saved');
    assert.deepEqual(errors, []);
    console.log('PASS: folder and message menus, legacy submenus, Move To and Copy To trees, parent and leaf selection, pointer and keyboard disclosure, 15-level focus and viewport scrolling.');
  } finally {
    await browser?.close();
    await new Promise((resolve) => server.close(resolve));
  }
})().catch((error) => { console.error(error); process.exitCode = 1; });
