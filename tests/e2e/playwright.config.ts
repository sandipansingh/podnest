import { defineConfig } from '@playwright/test'

/** `BROWSERS=webkit,firefox` tries others. WebKit is what Safari is built on. */
const browsers = (process.env.BROWSERS ?? 'chromium').split(',')

export default defineConfig({
  fullyParallel: true,
  forbidOnly: Boolean(process.env.CI),
  reporter: 'list',
  timeout: 60_000,
  use: { trace: 'off', screenshot: 'only-on-failure' },
  outputDir: '../../target/e2e',
  projects: browsers.map((name) => ({
    name,
    // The Linux build of WebKit sometimes crashes in its own way of drawing, which Safari does not have.
    retries: name === 'webkit' ? 1 : 0,
    use: {
      browserName: name as 'chromium' | 'firefox' | 'webkit',
      // See `addressOf` in podnest.ts.
      ignoreHTTPSErrors: name === 'webkit',
    },
  })),
})
