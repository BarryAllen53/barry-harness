const { defineConfig } = require('@playwright/test');
const path = require('node:path');

module.exports = defineConfig({
  testDir: __dirname,
  testMatch: 'layout.spec.js',
  workers: 1,
  forbidOnly: !!process.env.CI,
  outputDir: path.resolve(__dirname, '../../target/ui-results'),
  reporter: [['list'], ['html', { open: 'never', outputFolder: path.resolve(__dirname, '../../target/ui-report') }]],
  snapshotPathTemplate: process.env.GITHUB_ACTIONS === 'true'
    ? '{testDir}/snapshots/runner-{arg}{ext}'
    : '{testDir}/snapshots/{arg}{ext}',
  expect: {
    toHaveScreenshot: { animations: 'disabled', maxDiffPixelRatio: 0.002 },
  },
  use: {
    baseURL: 'http://127.0.0.1:8090',
    locale: 'en-US',
    timezoneId: 'UTC',
    reducedMotion: 'reduce',
    screenshot: 'only-on-failure',
    trace: 'retain-on-failure',
  },
  webServer: {
    command: 'python -m http.server 8090 --bind 127.0.0.1',
    cwd: path.resolve(__dirname, '../../target/ui-preview'),
    url: 'http://127.0.0.1:8090',
  },
});
