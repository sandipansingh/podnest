import { execFileSync, spawn } from 'node:child_process'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { connect, type AddressInfo } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { createServer, getCACertificates, setDefaultCACertificates } from 'node:tls'
import { fileURLToPath } from 'node:url'
import { test as base, expect, type Page } from '@playwright/test'

const program = fileURLToPath(new URL('../../target/debug/podnest-server', import.meta.url))

export const owner = {
  name: 'Ada',
  email: 'ada@example.com',
  password: 'a long enough password',
}

export type Podnest = { url: string; token: string }

/** A certificate for `localhost`, one for each process that runs tests. */
let certificate: Promise<{ key: Buffer; cert: Buffer }> | undefined
async function makeCertificate() {
  const folder = await mkdtemp(join(tmpdir(), 'podnest-e2e-cert-'))
  const at = (name: string) => join(folder, name)
  const made = ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1']
  const names = ['-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost']
  const files = ['-nodes', '-keyout', at('key'), '-out', at('cert')]
  execFileSync('openssl', [...made, ...names, ...files], { stdio: 'ignore' })
  const [key, cert] = [await readFile(at('key')), await readFile(at('cert'))]
  await rm(folder, { recursive: true })
  // For the tests that call the API themselves. The browser is told in playwright.config.ts.
  setDefaultCACertificates([...getCACertificates('bundled'), cert.toString()])
  return { key, cert }
}

/**
 * The address for the browser of something that listens on a port. Chromium and Firefox keep the
 * sign-in cookie also at `http://localhost`, but WebKit only with https, as on a real server.
 */
export async function addressOf(browserName: string, port: number) {
  if (browserName !== 'webkit') return { url: `http://localhost:${port}`, close: () => undefined }
  const server = createServer(await (certificate ??= makeCertificate()), (browser) => {
    const web = connect(port, '127.0.0.1')
    browser.on('error', () => web.destroy()).on('close', () => web.destroy())
    web.on('error', () => browser.destroy()).on('close', () => browser.destroy())
    browser.pipe(web).pipe(browser)
  })
  // A browser that does not trust the address yet hangs up.
  server.on('tlsClientError', () => undefined)
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done))
  const at = (server.address() as AddressInfo).port
  return { url: `https://localhost:${at}`, close: () => void server.close() }
}

/** Gives each test its own fresh install: only `web`, with SQLite and no owner yet. */
export const test = base.extend<{ podnest: Podnest; domain: string; port: string }>({
  /** The address of the dashboard for people, such as `podnest.localhost`. */
  domain: ['', { option: true }],
  /** The port of `web`. Without one, any that is free. */
  port: ['0', { option: true }],
  podnest: async ({ browserName, domain, page, port }, use) => {
    const folder = await mkdtemp(join(tmpdir(), 'podnest-e2e-'))
    const token = 'a-setup-token-for-tests'
    await writeFile(join(folder, 'setup-token'), token)
    const web = spawn(program, ['web'], {
      env: {
        PATH: process.env.PATH,
        PODNEST_DATA_DIR: folder,
        PODNEST_WEB_ADDR: `127.0.0.1:${port}`,
        PODNEST_ENGINE_SOCKET: join(folder, 'engine.sock'),
        ...(domain && { PODNEST_DASHBOARD_DOMAIN: domain }),
      },
      stdio: ['ignore', 'ignore', 'pipe'],
    })
    const stopped = new Promise<void>((done) => web.on('exit', () => done()))
    const lines: string[] = []
    let address: Awaited<ReturnType<typeof addressOf>> | undefined
    try {
      const listens = await new Promise<string>((found, failed) => {
        web.on('error', failed)
        web.on('exit', () => failed(new Error(`web stopped:\n${lines.join('\n')}`)))
        createInterface(web.stderr).on('line', (line) => {
          lines.push(line)
          const port = /listens on .*:(\d+)/.exec(line)?.[1]
          if (port) found(port)
        })
      })
      // The pages are tested with every feature, also with one that this version leaves out.
      await page.route('**/api/v1/system/features', (route) =>
        route.fulfill({ json: { planned: [] } }),
      )
      address = await addressOf(browserName, Number(listens))
      await use({ url: address.url, token })
      // The page may still ask through a test's own route, which would fail once `web` is gone.
      await page.unrouteAll({ behavior: 'ignoreErrors' })
    } finally {
      address?.close()
      web.kill()
      await stopped
      await rm(folder, { recursive: true, force: true })
    }
  },
})

/** Creates the owner through the setup link, as the installer shows it. Ends on the projects. */
export async function setUp(page: Page, podnest: Podnest) {
  await page.goto(`${podnest.url}/setup?token=${podnest.token}`)
  await page.getByLabel('Your name').fill(owner.name)
  await page.getByLabel('Email').fill(owner.email)
  await page.getByLabel('Password').fill(owner.password)
  await page.getByRole('button', { name: 'Create account' }).click()
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()
}

/**
 * For a test where the server really does what the page asks. If this version leaves all of these
 * features out (`OFF` in crates/actions/src/features.rs), the server refuses, so there is nothing
 * to try. Call it after `setUp`.
 */
export async function needsOneOf(page: Page, podnest: Podnest, features: string[]) {
  const answer = await page.request.get(`${podnest.url}/api/v1/system/features`)
  expect(answer.ok()).toBe(true)
  const { planned } = (await answer.json()) as { planned: string[] }
  const out = features.every((feature) => planned.includes(feature))
  test.skip(out, `This version leaves out: ${features.join(', ')}`)
}

export async function signIn(page: Page, password = owner.password) {
  await page.getByLabel('Email').fill(owner.email)
  await page.getByLabel('Password').fill(password)
  await page.getByRole('button', { name: 'Sign in' }).click()
}

/** Opens a page of the settings, which have their own menu. */
export async function openSettings(page: Page, name: string) {
  const menu = page.getByRole('navigation', { name: 'Settings' })
  if (!(await menu.isVisible())) {
    await page
      .getByRole('navigation', { name: 'Main' })
      .getByRole('link', { name: 'Settings' })
      .click()
  }
  await menu.getByRole('link', { name, exact: true }).click()
}

/** Fails the test when the page writes an error to the console. */
export function noErrors(page: Page) {
  const browser = page.context().browser()?.browserType().name()
  const isWebKit = browser === 'webkit'
  page.on('console', (message) => {
    const text = message.text()
    // WebKit also complains about what is still on its way when a page is left, and about a style
    // sheet of Playwright itself, for a screenshot.
    const inWebKit = /^Refused to apply a stylesheet|due to access control checks\.$/
    // Firefox says it of a font that is still on its way, after "[JavaScript Error: ".
    const inFirefox = /downloadable font: download failed/
    const expected =
      /Failed to load resource/.test(text) ||
      (isWebKit && inWebKit.test(text)) ||
      (browser === 'firefox' && inFirefox.test(text))
    expect.soft(message.type() === 'error' && !expected, text).toBe(false)
  })
  page.on('pageerror', (error) => {
    if (isWebKit && /due to access control checks\.$/.test(String(error))) return
    expect.soft(error, String(error)).toBeUndefined()
  })
}

/** What a button has copied. It is pasted, because Firefox lets no page read the clipboard. */
export async function copied(page: Page) {
  await page.evaluate(() => {
    const field = document.createElement('textarea')
    field.id = 'pasted'
    // Outside an open window, nothing takes the focus.
    const place = document.querySelector('dialog[open]') ?? document.body
    place.append(field)
    field.focus()
  })
  await page.keyboard.press('ControlOrMeta+V')
  const field = page.locator('#pasted')
  await expect(field).not.toHaveValue('')
  const text = await field.inputValue()
  await field.evaluate((element) => element.remove())
  return text
}

export { expect }
