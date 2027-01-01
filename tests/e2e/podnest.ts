import { spawn } from 'node:child_process'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import { test as base, expect, type Page } from '@playwright/test'

const program = fileURLToPath(new URL('../../target/debug/podnest-server', import.meta.url))

export const owner = {
  name: 'Ada',
  email: 'ada@example.com',
  password: 'a long enough password',
}

export type Podnest = { url: string; token: string }

/** Gives each test its own fresh install: only `web`, with SQLite and no owner yet. */
export const test = base.extend<{ podnest: Podnest; domain: string; port: string }>({
  /** The address of the dashboard for people, such as `podnest.localhost`. */
  domain: ['', { option: true }],
  /** The port of `web`. Without one, any that is free. */
  port: ['0', { option: true }],
  podnest: async ({ domain, page, port }, use) => {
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
      await use({ url: `http://localhost:${listens}`, token })
      // The page may still ask through a test's own route, which would fail once `web` is gone.
      await page.unrouteAll({ behavior: 'ignoreErrors' })
    } finally {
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

export { expect }
