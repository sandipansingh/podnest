import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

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
  await page.route('**/api/v1/servers/srv_paris', (route) =>
    route.fulfill({
      json: { id: 'srv_paris', name: 'Paris', kind: 'ssh', roles: [], status: 'online' },
    }),
  )
  await page.route('**/api/v1/servers/srv_paris/safety', (route) =>
    route.fulfill({ json: { available: true, working: false, problem: null, report: state } }),
  )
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

test("Podnest's own server is shown as planned", async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/server-safety`)
  await page.getByRole('main').getByRole('link').first().click()
  await expect(page.getByText('Planned: for now, this works only on other servers.')).toBeVisible()
})
