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
