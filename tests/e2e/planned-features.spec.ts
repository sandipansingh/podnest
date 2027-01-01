import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** Podnest as it is when a release leaves these features out. */
const leaveOut = (page: Page, planned: string[]) =>
  page.route('**/api/v1/system/features', (route) => route.fulfill({ json: { planned } }))

const server = { id: 'srv_paris', name: 'Paris', kind: 'ssh', roles: [], status: 'online' }

const bare = {
  at: 1_798_678_000_000,
  system: 'Ubuntu 24.04.3 LTS',
  can_change: true,
  can_update: true,
  ssh: { ports: [22], passwords: true, root_login: 'yes', managed: false, working_keys: [] },
  open: [],
  firewall: { on: false, ports: [], other: null },
  guard: { on: false, blocked: [] },
  crowdsec: { on: false, other: false, blocked: [] },
  updates: {
    checked_at: null,
    known: true,
    waiting: [{ name: 'libc6', from: '1', to: '2', security: true, docker: false }],
    automatic: false,
    restart_needed: false,
  },
  pending: null,
}

async function showSafety(page: Page, url: string, report: object) {
  await page.route('**/api/v1/servers/srv_paris', (route) => route.fulfill({ json: server }))
  await page.route('**/api/v1/servers/srv_paris/safety', (route) =>
    route.fulfill({ json: { working: false, problem: null, report } }),
  )
  await page.goto(`${url}/server-safety/srv_paris`)
  await expect(page.getByRole('heading', { name: 'Updates' })).toBeVisible()
}

const part = (page: Page, name: RegExp) => page.getByRole('region', { name })

test('no server can be ordered when that is planned', async ({ page, podnest }) => {
  await leaveOut(page, ['rent_server'])
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers/new`)
  await expect(page.getByText('Own key')).toBeVisible()
  await expect(page.getByText('Order one')).toHaveCount(0)

  // Somebody may have saved this address.
  await page.goto(`${podnest.url}/servers/order`)
  await expect(page.getByText('Ordering a server from a cloud host is planned.')).toBeVisible()
  await expect(page.getByLabel('Provider')).toHaveCount(0)
})

test('nothing new protects a server when that is planned', async ({ page, podnest }) => {
  await leaveOut(page, ['server_protection', 'crowdsec', 'system_updates'])
  await setUp(page, podnest)
  await showSafety(page, podnest.url, bare)
  await expect(page.getByText('Switching on CrowdSec is planned.')).toBeVisible()
  for (const name of [/^Firewall/, /^SSH/, /^Fail2ban/, /^CrowdSec/, /^Updates/]) {
    await expect(part(page, name).getByRole('button')).toHaveCount(0)
  }
  await expect(page.getByRole('button', { name: 'Look again' })).toHaveCount(0)
})

test('a protection that is there can be switched off', async ({ page, podnest }) => {
  await leaveOut(page, ['server_protection', 'crowdsec', 'system_updates'])
  await setUp(page, podnest)
  await showSafety(page, podnest.url, {
    ...bare,
    ssh: { ...bare.ssh, passwords: false, managed: true },
    firewall: { on: true, ports: [], other: null },
    guard: { on: true, blocked: ['198.51.100.7'] },
    crowdsec: { on: true, other: false, blocked: [] },
    updates: { ...bare.updates, automatic: true },
  })
  const button = (where: RegExp, name: string) =>
    part(page, where).getByRole('button', { name, exact: true })
  await expect(button(/^Firewall/, 'Switch off')).toBeEnabled()
  await expect(button(/^SSH/, 'Switch passwords on')).toBeEnabled()
  await expect(button(/^Fail2ban/, 'Switch off')).toBeEnabled()
  await expect(button(/^CrowdSec/, 'Switch off')).toBeEnabled()
  await expect(button(/^Updates/, 'Switch automatic updates off')).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Let 198.51.100.7 in again' })).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Look again' })).toBeEnabled()
  await expect(page.getByRole('button', { name: /^Install/ })).toHaveCount(0)
})

test('an app stays where it is when moves and copies are planned', async ({ page, podnest }) => {
  const planned = ['several_servers']
  await leaveOut(page, planned)
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) =>
    (await page.request.post(api + path, { data, headers: { Origin: podnest.url } })).json()
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const app = await post('/services', { environment_id, kind: 'app', name: 'Web' })
  await post('/servers', { team_id, name: 'Berlin', host: '203.0.113.7' })
  const address = `${podnest.url}/projects/${project.id}/apps/${app.id}`

  // The app has a copy from before. It can lose it, and get no other.
  await page.route(`**/api/v1/services/${app.id}/servers`, (route) =>
    route.fulfill({
      json: {
        items: [
          { server_id: 'srv_local', name: 'Main', own: true, state: null, problem: null },
          { server_id: 'srv_paris', name: 'Paris', own: false, state: 'running', problem: null },
        ],
      },
    }),
  )
  await page.goto(`${address}/servers`)
  await expect(page.getByText('Running one app on several servers is planned.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Add server' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Remove Paris' })).toBeEnabled()

  // An app that may keep data is asked about by the server itself.
  const move = page.getByRole('button', { name: 'Move to another server' })
  await page.goto(`${address}/settings`)
  await expect(move).toBeVisible()
  planned.push('move_app')
  await page.reload()
  await expect(move).toBeVisible()
  planned.push('move_data')
  await page.reload()
  await expect(page.getByRole('button', { name: 'Delete app' })).toBeVisible()
  await expect(move).toHaveCount(0)

  // One that failed is still told.
  await page.route(`**/api/v1/services/${app.id}/move`, (route) =>
    route.fulfill({ json: { state: 'failed', error: 'The disk is full.', server_id: 'srv_x' } }),
  )
  await page.reload()
  await expect(page.getByText('The disk is full.')).toBeVisible()
  await expect(move).toHaveCount(0)
})
