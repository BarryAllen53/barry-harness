const { test, expect } = require('@playwright/test');
const { readFileSync } = require('node:fs');
const { calculateClamp } = require('utopia-core');

const sizes = [
  [320, 568], [360, 640], [390, 844], [844, 390], [768, 1024],
  [1000, 700], [1001, 700], [1024, 768], [1180, 700], [1181, 561],
  [1280, 560], [1280, 630], [1280, 720], [1366, 768], [1440, 900], [1920, 1080],
];

async function openChat(page, width, height) {
  await page.setViewportSize({ width, height });
  await page.clock.setFixedTime(new Date('2026-12-31T12:00:00Z'));
  await page.goto('/');
  await expect(page.locator('.chat-title')).toHaveText('Preview conversation');
  await page.getByRole('button', { name: 'Later', exact: true }).click();
  await expect(page.locator('#composer-input')).toBeVisible();
}

async function checkChat(page) {
  const chat = page.locator('.conversation');
  const input = page.locator('#composer-input');
  await expect(chat).toBeInViewport({ ratio: 0.9 });
  await expect(input).toBeInViewport({ ratio: 0.95 });
  await expect.poll(() => chat.evaluate(el => el.clientHeight)).toBeGreaterThanOrEqual(120);
  const issues = await page.evaluate(() => {
    const problems = [];
    for (const el of document.querySelectorAll('html, .app-main, .chat, .conversation, .composer, .workspace-panel, .message-actions, .mobile-nav')) {
      if (el.clientWidth && el.scrollWidth > el.clientWidth + 1) problems.push(el.className || el.tagName);
    }
    for (const el of document.querySelectorAll('.message-actions button')) {
      if (el.clientWidth && (el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1)) problems.push(el.innerText);
    }
    const box = document.querySelector('#composer-input').getBoundingClientRect();
    if (document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)?.id !== 'composer-input') problems.push('Covered composer');
    return problems;
  });
  expect(issues).toEqual([]);
}

test('message spacing follows the Utopia container scale', () => {
  const css = readFileSync('../styles/tokens.css', 'utf8');
  for (const [name, minSize, maxSize] of [['inset', 8, 20], ['gap', 4, 12], ['action-size', 12, 16]]) {
    const value = calculateClamp({ minWidth: 320, maxWidth: 960, minSize, maxSize, relativeTo: 'container' });
    expect(css).toContain(`--message-${name}: ${value};`);
  }
});

test('conversation routes load the syntax worker without changing source text', async ({ page }) => {
  await openChat(page, 1280, 630);
  await expect(page).toHaveURL(/\/conversation\//);
  const source = 'fn main() {}';
  await page.evaluate(text => {
    const block = document.createElement('syntax-code');
    block.id = 'rust-source';
    block.dataset.language = 'rust';
    block.textContent = text;
    document.querySelector('.conversation').append(block);
  }, source);
  await expect(page.locator('#rust-source span').first()).toHaveText('fn');
  expect(await page.locator('#rust-source').evaluate(el => el.shadowRoot.textContent)).toBe(source);
});

test('resizing in both directions keeps chat and input accessible', async ({ page }) => {
  await openChat(page, 1280, 630);
  for (const [width, height] of [...sizes, ...sizes.slice().reverse()]) {
    await test.step(`${width} × ${height}`, async () => {
      await page.setViewportSize({ width, height });
      const compact = width <= 1180 || height <= 560;
      await expect(page.locator('.mobile-nav')).toBeVisible({ visible: compact });
      await expect(page.locator('.session-rail')).toBeVisible({ visible: !compact });
      await checkChat(page);
    });
  }
});

test('context details, workspace and model selection fit a short desktop window', async ({ page }) => {
  await openChat(page, 1280, 630);
  for (const selector of ['.workspace-title h2', '.workspace-branch-chip']) {
    const label = page.locator(selector);
    await label.evaluate(el => { el.textContent = 'extra-long-workspace-name'.repeat(4); });
    expect(await label.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  }
  await page.getByRole('button', { name: 'Context details', exact: true }).click();
  await expect(page.locator('.status-facts')).toBeVisible();
  await checkChat(page);
  await page.locator('.model-trigger').click();
  await expect(page.locator('.model-popover')).toBeInViewport({ ratio: 0.99 });
  await page.locator('.model-close').click();
  await page.getByRole('button', { name: 'Close project panel' }).click();
  await checkChat(page);
  await page.locator('.workspace-toggle').click();
  await expect(page.locator('.workspace-title h2')).toBeInViewport();
  await checkChat(page);
});

test('commands and settings remain reachable on phones', async ({ page }) => {
  await openChat(page, 320, 568);
  const actions = page.locator('.message-assistant .message-actions').last();
  await actions.scrollIntoViewIfNeeded();
  const rows = await actions.locator('button').evaluateAll(buttons => buttons.map(button => {
    const range = document.createRange();
    range.selectNodeContents(button);
    return range.getBoundingClientRect().height / parseFloat(getComputedStyle(button).lineHeight);
  }));
  expect(rows.length).toBeGreaterThanOrEqual(4);
  expect(Math.max(...rows)).toBeLessThan(1.5);
  await page.getByText('Controls', { exact: true }).click();
  await page.getByText('Commands', { exact: true }).click();
  const last = page.locator('.palette-item').last();
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport({ ratio: 0.98 });
  await page.locator('.palette').getByRole('button', { name: 'Close' }).click();
  await page.getByText('Menu', { exact: true }).click();
  await page.getByText('Settings', { exact: true }).click();
  const sections = page.locator('select.mobile-settings');
  const entries = await sections.locator('option').allTextContents();
  expect(entries.length).toBeGreaterThanOrEqual(13);
  for (const label of entries) {
    await sections.selectOption({ label });
    await expect.poll(() => page.locator('.settings').evaluate(el => el.scrollWidth - el.clientWidth), { message: label }).toBeLessThanOrEqual(1);
  }
});

test('settings use a grouped sidebar on desktop and a section picker on phones', async ({ page }) => {
  await openChat(page, 1280, 800);
  await page.keyboard.press('Control+,');
  await expect(page.locator('.settings')).toBeVisible();
  const nav = page.locator('.settings-nav');
  await expect(nav).toBeVisible();
  await expect(page.locator('select.mobile-settings')).toBeHidden();
  await expect(nav.locator('.settings-nav-group')).toHaveText(['Connections', 'Conversation', 'Device', 'System']);
  const tabs = nav.locator('[role="tab"]');
  await expect(tabs).toHaveCount(13);
  await expect(nav.locator('[role="tab"][aria-selected="true"]')).toHaveText('Providers');
  for (const label of await tabs.allTextContents()) {
    await nav.locator('[role="tab"]', { hasText: label }).click();
    await expect(page.locator('.settings-title')).toHaveText(label);
    await expect.poll(() => page.locator('.settings-main').evaluate(el => el.scrollWidth - el.clientWidth), { message: label }).toBeLessThanOrEqual(1);
  }
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(nav).toBeHidden();
  const sections = page.locator('select.mobile-settings');
  await expect(sections).toBeVisible();
  for (const label of ['Providers', 'Remote', 'About']) {
    await sections.selectOption({ label });
    await expect(page.locator('.settings-title')).toHaveText(label);
    await expect.poll(() => page.locator('.settings').evaluate(el => el.scrollWidth - el.clientWidth), { message: label }).toBeLessThanOrEqual(1);
  }
});

test('queued messages show when they are read and can be removed', async ({ page }) => {
  await openChat(page, 1280, 630);
  const input = page.locator('#composer-input');
  const queue = page.locator('.queued-item');
  await input.fill('Start the work');
  await page.getByRole('button', { name: 'Send message', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Stop generating', exact: true })).toBeVisible();
  const add = page.getByRole('button', { name: 'Queue message for the agent', exact: true });
  await input.fill('/review later');
  await add.click();
  await expect(queue).toContainText('Unread · sent after this response');
  await page.getByRole('button', { name: 'Remove queued message', exact: true }).click();
  await expect(queue).toHaveCount(0);
  await input.fill('Also check the ammo');
  await add.click();
  const read = page.locator('.message-user', { hasText: 'Also check the ammo' });
  await expect(read).toHaveCount(1);
  await expect(read.locator('.message-read')).toHaveText('Queued · Read');
  await expect(read.getByRole('heading')).toContainText('queued message, read by Barry');
  await expect(queue).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Stop generating', exact: true })).toBeVisible();
  const before = read.locator('xpath=ancestor::li/preceding-sibling::li[1]//article');
  const after = read.locator('xpath=ancestor::li/following-sibling::li//article');
  await expect(before).toContainText('for "Start the work"');
  await expect(page.getByRole('button', { name: 'Send message', exact: true })).toBeVisible({ timeout: 15000 });
  await expect(after).toHaveCount(1);
  await expect(after).toContainText('Second pass: writing the summary.');
  await expect(after).not.toContainText('for "Also check the ammo"');
  await expect(before).not.toContainText('Second pass: writing the summary.');
  await expect(page.locator('.message-user', { hasText: '/review later' })).toHaveCount(0);
});

test('Full Access stays off until its warning is accepted', async ({ page }) => {
  await openChat(page, 1280, 630);
  const permissions = page.getByRole('combobox', { name: 'Permissions', exact: true });
  const before = await permissions.inputValue();
  const warning = page.getByRole('dialog', { name: 'Warning: Full Access never asks for permission' });
  await permissions.selectOption('allow');
  await expect(warning).toBeVisible();
  await expect(warning.locator('.access-warning-risk')).toContainText('without showing you first');
  await expect(warning.getByRole('button', { name: 'Cancel' })).toBeFocused();
  await warning.getByRole('button', { name: 'Cancel' }).click();
  await expect(permissions).toHaveValue(before);
  await permissions.selectOption('allow');
  await warning.getByRole('button', { name: 'I understand, enable Full Access' }).click();
  await expect(warning).toBeHidden();
  await expect(permissions).toHaveValue('allow');
});

test('read aloud waits for the voices and reads only the answer', async ({ page }) => {
  await page.addInitScript(() => {
    window.spoken = [];
    let asked = 0;
    const voices = [
      { name: 'Google US English', lang: 'en-US', localService: false },
      { name: 'Microsoft Tolga - Turkish (Turkey)', lang: 'tr-TR', localService: true },
      { name: 'Microsoft Zira - English (United States)', lang: 'en-US', localService: true },
    ];
    window.SpeechSynthesisUtterance = class { constructor(text) { this.text = text; } };
    Object.defineProperty(window, 'speechSynthesis', { value: {
      getVoices: () => (asked++ < 3 ? [] : voices),
      speak: part => window.spoken.push({ text: part.text, lang: part.lang, voice: part.voice?.name }),
      cancel: () => {},
    } });
  });
  await openChat(page, 1280, 630);
  for (const [text, voice] of [
    ['Testler tamam ve bir daha denedim, sorun yok.', 'Microsoft Tolga - Turkish (Turkey)'],
    ['All of the tests pass and it is ready.', 'Microsoft Zira - English (United States)'],
  ]) {
    await page.evaluate(() => { window.spoken = []; });
    await page.locator('#composer-input').fill(`Say ${text}`);
    await page.getByRole('button', { name: 'Send message', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Stop generating', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Send message', exact: true })).toBeVisible({ timeout: 15000 });
    await page.getByRole('button', { name: 'Read aloud', exact: true }).last().click();
    await expect.poll(() => page.evaluate(() => window.spoken.map(part => part.text).join(' '))).toBe(text);
    expect(await page.evaluate(() => window.spoken[0].voice)).toBe(voice);
  }
});

for (const [theme, width, height] of [['Light', 1280, 630], ['Dark', 320, 568], ['High contrast', 390, 844]]) {
  test(`${theme} at ${width} × ${height}`, async ({ page }) => {
    await openChat(page, 1280, 630);
    await page.getByText(theme, { exact: true }).click();
    await page.setViewportSize({ width, height });
    await checkChat(page);
    const font = readFileSync(require.resolve('@fontsource-variable/inter/files/inter-latin-wght-normal.woff2')).toString('base64');
    await page.addStyleTag({ content: `
      @font-face { font-family: TestInter; src: url(data:font/woff2;base64,${font}); font-weight: 100 900; }
      html, body, button, select, textarea, input { font-family: TestInter, sans-serif !important; }
      :root { --font-display: TestInter; --font-sans: TestInter; }
      * { scrollbar-width: none; }
    ` });
    await page.evaluate(async () => {
      await document.fonts.ready;
      const log = document.querySelector('.conversation');
      log.scrollTop = log.scrollHeight;
    });
    await expect(page).toHaveScreenshot(`${theme.toLowerCase().replace(' ', '-')}-${width}.png`);
  });
}
