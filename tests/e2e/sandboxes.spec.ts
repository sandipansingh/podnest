import type { Page } from '@playwright/test'
import { expect, openSettings, setUp, test } from './podnest.ts'

// Nothing here has an engine, so no sandbox can start. A stand-in answers its routes, in the shape
// that `crates/api/src/routes/sandboxes` describes.

const MINUTE = 60_000
type Item = Record<string, unknown>

async function standIn(page: Page, start: { enabled: boolean; sandboxes?: Item[]; runs?: Item[] }) {
  const me = await (await page.request.get(new URL('/api/v1/me', page.url()).href)).json()
  const team_id = me.teams[0].id
  const changes: { request: string; body: unknown }[] = []
  let settings: Item = {
    enabled: start.enabled,
    server_id: 'srv_local',
    only_gvisor: false,
    per_team: 3,
    at_once: 5,
    images: ['python:3.13-slim', 'alpine:3.22'],
  }
  const sandboxes: Item[] = (start.sandboxes ?? []).map((one) => ({ ...one, team_id }))
  const runs = [...(start.runs ?? [])]
  await page.route(/\/api\/v1\/sandbox(es|-settings)(\/|\?|$)/, (route) => {
    const request = route.request()
    const path = new URL(request.url()).pathname.replace('/api/v1', '')
    const [, , id] = path.split('/')
    const one = sandboxes.find((item) => item.id === id)
    if (request.method() === 'GET') {
      if (path === '/sandbox-settings') return route.fulfill({ json: settings })
      if (path.endsWith('/runs')) return route.fulfill({ json: { items: runs, next: null } })
      return route.fulfill({ json: one ?? { items: sandboxes, next: null } })
    }
    const body = request.postDataJSON()
    changes.push({ request: `${request.method()} ${path}`, body })
    if (path === '/sandbox-settings') settings = body
    if (path === '/sandboxes') {
      sandboxes.unshift({ ...sandbox, ...body, team_id })
    }
    if (path.endsWith('/commands')) {
      runs.unshift({ ...run, id: 'run_2', what: body.command, output: 'hello\n' })
    }
    if (request.method() === 'DELETE') Object.assign(one!, { state: 'ended', ended_at: Date.now() })
    return route.fulfill({ json: { id: sandbox.id, audit_event_id: 'evt_1' } })
  })
  return { changes, team_id }
}

const sandbox = {
  id: 'sbx_1',
  image: 'python:3.13-slim',
  internet: false,
  memory_mb: 512,
  minutes: 15,
  state: 'running',
  isolation: 'container',
  created_at: Date.now(),
  ends_at: Date.now() + 12 * MINUTE,
  ended_at: null,
  message: null,
}
const run = {
  id: 'run_1',
  kind: 'command',
  what: 'python broken.py',
  state: 'done',
  exit_code: 1,
  message: null,
  output: 'Traceback (most recent call last):\n  <b>not HTML</b>',
  is_base64: false,
}

test('sandboxes are off until the owner sets them up', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { changes } = await standIn(page, { enabled: false })
  await openSettings(page, 'Sandboxes')
  await expect(page.getByText('Sandboxes are off')).toBeVisible()
  await expect(page.getByRole('button', { name: 'New sandbox' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Set up' }).click()
  const form = page.getByRole('dialog', { name: 'Settings of sandboxes' })
  await expect(form).toContainText('shares the kernel of its server')
  await form.getByLabel('Teams may start sandboxes').check()
  await form.getByLabel('For each team').fill('2')
  await form.getByLabel('Allowed images').fill('alpine:3.22\nnode:24-slim\n')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(form).toBeHidden()
  await expect(page.getByRole('button', { name: 'New sandbox' })).toBeVisible()
  expect(changes).toEqual([
    {
      request: 'PUT /sandbox-settings',
      body: {
        enabled: true,
        server_id: 'srv_local',
        only_gvisor: false,
        per_team: 2,
        at_once: 5,
        images: ['alpine:3.22', 'node:24-slim'],
      },
    },
  ])
})

test('a sandbox is started, runs a command and is stopped', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { changes, team_id } = await standIn(page, { enabled: true, runs: [run] })
  await page.goto(`${podnest.url}/sandboxes`)
  await page.getByRole('button', { name: 'New sandbox' }).click()
  const form = page.getByRole('dialog', { name: 'New sandbox' })
  await form.getByLabel('Image').selectOption('alpine:3.22')
  await form.getByLabel('It may use the internet').check()
  await expect(form).toContainText('can then send out everything')
  await form.getByRole('button', { name: 'Start sandbox' }).click()

  await expect(page.getByRole('heading', { name: 'alpine:3.22' })).toBeVisible()
  const ran = page.getByRole('list', { name: 'What ran' }).getByRole('listitem')
  await expect(ran).toContainText('Failed')
  await expect(ran).toContainText('Exit code 1')
  await expect(ran).toContainText('<b>not HTML</b>')
  await page.getByLabel('Command', { exact: true }).fill('echo hello')
  await page.getByRole('button', { name: 'Run', exact: true }).click()
  await expect(ran.first()).toContainText('$ echo hello')
  await expect(page.getByLabel('Command', { exact: true })).toHaveValue('')

  await page.getByRole('button', { name: 'Stop' }).click()
  await expect(page.getByRole('dialog')).toContainText('All files in it are lost')
  await page.getByRole('button', { name: 'Stop sandbox' }).click()
  await expect(page.getByLabel('Command', { exact: true })).toHaveCount(0)
  expect(changes).toEqual([
    {
      request: 'POST /sandboxes',
      body: { team_id, image: 'alpine:3.22', memory_mb: 512, minutes: 15, internet: true },
    },
    { request: 'POST /sandboxes/sbx_1/commands', body: { command: 'echo hello', seconds: 30 } },
    { request: 'DELETE /sandboxes/sbx_1', body: null },
  ])
})
