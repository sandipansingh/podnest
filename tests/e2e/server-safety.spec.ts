import type { Page } from '@playwright/test'
import { expect, needsOneOf, setUp, test } from './podnest.ts'

const report = {
  at: 1_798_678_000_000,
  system: 'Ubuntu 24.04.3 LTS',
  can_change: true,
  can_update: true,
  ssh: {
    ports: [22],
    passwords: true,
    root_login: 'yes',
    managed: false,
    working_keys: [{ user: 'root', fingerprint: 'SHA256:r0WxDspgsYQwrPQeBq2JYTn' }],
  },
  open: [
    { port: 22, protocol: 'tcp', by: 'sshd', docker: false, closed: false },
    { port: 3306, protocol: 'tcp', by: 'mysqld', docker: false, closed: false },
    { port: 5432, protocol: 'tcp', by: 'shop-db', docker: true, closed: false },
  ],
  firewall: { on: false, ports: [], other: null },
  guard: { on: true, blocked: ['198.51.100.7'] },
  crowdsec: { on: false, other: false, blocked: [] as string[] },
  updates: {
    checked_at: 1_798_678_000_000,
    known: true,
    waiting: [
      { name: 'libc6', from: '2.39-1', to: '2.39-2', security: true, docker: false },
      { name: 'docker-ce', from: '29.1', to: '29.2', security: false, docker: true },
    ],
    automatic: false,
    restart_needed: false,
  },
  pending: null as object | null,
}

/** Plays the part of a server, which the tests do not have. */
async function play(page: Page) {
  const sent: object[] = []
  const state = { ...report }
  let daily = false
  await page.route('**/api/v1/servers/srv_paris', (route) =>
    route.fulfill({
      json: { id: 'srv_paris', name: 'Paris', kind: 'ssh', roles: [], status: 'online' },
    }),
  )
  await page.route('**/api/v1/servers/srv_paris/safety', (route) =>
    route.fulfill({ json: { working: false, problem: null, report: state, daily_look: daily } }),
  )
  await page.route('**/api/v1/servers/srv_paris/safety/daily-look*', (route) => {
    const { on } = route.request().postDataJSON()
    if (route.request().url().includes('plan=true')) {
      const change = { before: null, after: null, warnings: ['Nothing is installed.'] }
      return route.fulfill({ json: { plan_id: null, change } })
    }
    daily = on
    sent.push({ daily: on })
    return route.fulfill({ json: { id: 'srv_paris', audit_event_id: 'evt_1' } })
  })
  await page.route('**/api/v1/servers/srv_paris/safety/changes*', (route) => {
    const step = route.request().postDataJSON()
    if (route.request().url().includes('plan=true')) {
      const change = { before: null, after: null, warnings: ['3306/tcp (mysqld) will be closed.'] }
      return route.fulfill({ json: { plan_id: null, change } })
    }
    sent.push(step)
    if (step.what === 'firewall') {
      state.firewall = { on: true, ports: step.ports, other: null }
      state.pending = { kind: 'firewall', since: report.at, until: report.at + 600_000 }
    }
    if (step.what === 'crowd_sec') {
      state.crowdsec = { on: step.on, other: false, blocked: ['203.0.113.77'] }
    }
    if (step.what === 'keep') state.pending = null
    return route.fulfill({ json: { audit_event_id: 'evt_1' } })
  })
  return sent
}

test('a firewall is switched on after a warning, and then kept', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const sent = await play(page)
  await page.goto(`${podnest.url}/server-safety/srv_paris`)
  await expect(page.getByRole('heading', { name: 'Safety of Paris' })).toBeVisible()
  await expect(page.getByRole('row', { name: /5432\/tcp shop-db \(container\)/ })).toBeVisible()

  const ports = page.getByLabel('Also open')
  const on = page.getByRole('region', { name: 'Firewall' }).getByRole('button')
  await ports.fill('ssh')
  await expect(on).toBeDisabled()
  await ports.fill('51820/udp')
  await on.click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('3306/tcp (mysqld) will be closed.')).toBeVisible()
  await dialog.getByRole('button', { name: 'Switch it on' }).click()

  const keep = page.getByRole('region', { name: 'Keep this change?' })
  await expect(keep).toBeVisible()
  await keep.getByRole('button', { name: 'Keep' }).click()
  await dialog.getByRole('button', { name: 'Keep the change' }).click()
  await expect(keep).toBeHidden()
  const named = [{ port: 51820, protocol: 'udp' }]
  expect(sent).toEqual([{ what: 'firewall', on: true, ports: named }, { what: 'keep' }])
})

test('CrowdSec is switched on and an address is let in again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const sent = await play(page)
  await page.goto(`${podnest.url}/server-safety/srv_paris`)
  const part = page.getByRole('region', { name: 'CrowdSec' })
  const dialog = page.getByRole('dialog')
  await part.getByRole('button', { name: 'Switch on' }).click()
  await dialog.getByRole('button', { name: 'Switch it on' }).click()
  await part.getByRole('button', { name: 'Let 203.0.113.77 in again' }).click()
  await dialog.getByRole('button', { name: 'Let it in' }).click()
  await expect(dialog).toBeHidden()
  const unblocked = { what: 'unblock', address: '203.0.113.77' }
  expect(sent).toEqual([{ what: 'crowd_sec', on: true }, unblocked])
})

test('a daily look is switched on after a question, and off again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await needsOneOf(page, podnest, ['system_updates'])
  const sent = await play(page)
  await page.goto(`${podnest.url}/server-safety/srv_paris`)
  const part = page.getByRole('region', { name: 'Look every day' })
  await part.getByRole('button', { name: 'Switch on' }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('Nothing is installed.')).toBeVisible()
  await dialog.getByRole('button', { name: 'Switch it on' }).click()
  await part.getByRole('button', { name: 'Switch off' }).click()
  await expect(part.getByRole('button', { name: 'Switch on' })).toBeVisible()
  expect(sent).toEqual([{ daily: true }, { daily: false }])
})

test('a scan of images is ordered and its result is shown', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await play(page)
  const hole = { severity: 'critical', id: 'CVE-2026-1', program: 'zlib', version: '1.2' }
  const counts = { critical: 1, high: 0, medium: 0, other: 0, fixable: 1, known: true }
  const worst = [{ ...hole, fixed_in: '1.3' }]
  const apps = [{ service_id: 'svc_1', name: 'Shop', ...counts, worst, problem: null }]
  let scanned = false
  const images = '**/api/v1/servers/srv_paris/safety/images'
  await page.route(images, (route) => {
    const found = scanned ? { at: report.at, apps } : null
    return route.fulfill({ json: { report: found, working: false, problem: null } })
  })
  await page.route(`${images}/scan`, (route) => {
    scanned = true
    return route.fulfill({ json: { audit_event_id: 'evt_1' } })
  })
  await page.goto(`${podnest.url}/server-safety/srv_paris`)
  await page.getByRole('button', { name: 'Scan now' }).click()
  const shop = page.getByRole('region', { name: 'Shop' })
  await expect(shop.getByText('A newer version closes 1 of 1.')).toBeVisible()
  await shop.getByText('Show the worst').click()
  await expect(shop.getByText('critical: zlib 1.2, CVE-2026-1, closed in 1.3')).toBeVisible()
})

test("Podnest's own server can be looked at too", async ({ page, podnest }) => {
  await setUp(page, podnest)
  await needsOneOf(page, podnest, ['server_protection', 'crowdsec', 'system_updates'])
  await page.goto(`${podnest.url}/server-safety`)
  await page.getByRole('main').getByRole('link').first().click()
  await expect(page.getByText('Nobody has looked at this server yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Look again' }).click()
  await expect(page.getByText('Podnest is working on this server…')).toBeVisible()
})

test('the check of new versions is switched on and off', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/server-safety`)
  const part = page.getByRole('region', { name: 'Check new versions' })
  await part.getByRole('button', { name: 'Switch on' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch it on' }).click()
  await expect(part.getByText('On for all apps.')).toBeVisible()
  await page.reload()
  await part.getByRole('button', { name: 'Switch off' }).click()
  await expect(part.getByText('Off.')).toBeVisible()
})
