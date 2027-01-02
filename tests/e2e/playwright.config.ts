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
    use: {
      browserName: name as 'chromium' | 'firefox' | 'webkit',
      // See `addressOf` in podnest.ts.
      ignoreHTTPSErrors: name === 'webkit',
      // The others need no permission to copy, and do not know it by name.
      ...(name === 'chromium' && { permissions: ['clipboard-read', 'clipboard-write'] }),
      // The Linux build of WebKit sometimes crashes while something moves, in a part that draws only
      // there and not in Safari.
      ...(name === 'webkit' && { contextOptions: { reducedMotion: 'reduce' as const } }),
    },
  })),
})
