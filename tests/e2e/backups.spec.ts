import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

// These tests have no engine, so nothing can be backed up. A stand-in answers the routes for backups,
// in the shape that `crates/api/src/routes/backups` describes. Everything else is the real server.

const at = Date.UTC(2026, 11, 31, 3, 0)
const service = {
  id: 'svc_1',
  environment_id: 'env_1',
  project_id: 'prj_1',
  server_id: 'srv_local',
  kind: 'database',
  name: 'shop-db',
  slug: 'shop-db',
  settings: {},
  created_at: at,
}
const sftp = {
  kind: 'backup_stores',
  id: 'sftp',
  name: 'SFTP',
  experimental: true,
  fields: [
    { id: 'host', name: 'Server', help: 'The name.', secret: false, required: true },
    { id: 'password', name: 'Password', help: 'Or a key.', secret: true, required: false },
    { id: 'private_key', name: 'Private key', help: 'The file.', secret: true, required: false },
  ],
}
const store = {
  id: 'sto_1',
  team_id: '',
  kind: 'sftp',
  name: 'Box',
  settings: [
    { name: 'host', secret: false, value: 'a.example.com' },
    { name: 'password', secret: true, value: null },
  ],
}
const plan = {
  id: 'pln_1',
  service_id: 'svc_1',
  store_id: 'sto_1',
  schedule: '30 3 * * *',
  time_zone: 'Asia/Kolkata',
  keep_count: 7,
  keep_days: null,
  enabled: true,
  next_run_at: at,
}
const backup = {
  id: 'bkp_1',
  created_at: at,
  service_id: 'svc_1',
  plan_id: 'pln_1',
  store_id: 'sto_1',
  state: 'done',
  size_bytes: 1_500_000,
  reason: 'schedule',
  verified_at: at,
}

type Change = { request: string; body: unknown }
type Item = Record<string, unknown>

/** Answers for the routes that are planned, and remembers every change. */
async function standIn(page: Page, start: { stores?: Item[]; plans?: Item[]; backups?: Item[] }) {
  const changes: Change[] = []
  const me = await (await page.request.get(new URL('/api/v1/me', page.url()).href)).json()
  const team_id = me.teams[0].id
  const lists: Record<string, Item[]> = {
    'backup-stores': (start.stores ?? [store]).map((item) => ({ ...item, team_id })),
    'backup-plans': start.plans ?? [plan],
    backups: start.backups ?? [backup],
    providers: [sftp, { ...sftp, kind: 'git', id: 'gitlab', name: 'GitLab' }],
    services: [service],
    projects: [{ id: 'prj_1', team_id, name: 'Shop', slug: 'shop', created_at: at }],
  }
  const pattern =
    /\/api\/v1\/(backup-stores|backup-plans|backups|providers|services|projects)(\/|\?|$)/
  await page.route(pattern, async (route) => {
    const request = route.request()
    const [name = '', id] = new URL(request.url()).pathname.replace('/api/v1/', '').split('/')
    const items = lists[name] ?? []
    if (request.method() === 'GET') return route.fulfill({ json: { items, next: null } })
    const path = new URL(request.url()).pathname.replace('/api/v1', '')
    const body = request.postDataJSON()
    const { search } = new URL(request.url())
    changes.push({ request: `${request.method()} ${path}${search}`, body })
    if (request.method() === 'DELETE') lists[name] = items.filter((item) => item.id !== id)
    if (request.method() === 'PATCH') {
      lists[name] = items.map((item) =>
        item.id === id ? { ...item, ...body, settings: item.settings } : item,
      )
    }
    if (path === '/backups') {
      lists[name] = [
        { ...body, id: 'bkp_2', created_at: at, state: 'queued', reason: 'manual' },
        ...items,
      ]
    }
    if (path === '/backup-plans') lists[name] = [...items, { ...body, id: 'pln_2', enabled: true }]
    if (path === '/backup-stores') lists[name] = [...items, { ...body, id: 'sto_2', settings: [] }]
    if (path.endsWith('/restore')) {
      lists[name] = items.map((item) => ({ ...item, restore: { state: 'running' } }))
    }
    if (path.endsWith('/verify')) {
      lists[name] = items.map((item) => ({ ...item, check: { state: 'running' } }))
    }
    return route.fulfill({ json: { id: id ?? 'new', audit_event_id: 'evt_1' } })
  })
  return changes
}

test('a restore asks first, and names the database, the time and what is lost', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const changes = await standIn(page, {})
  await page.goto(`${podnest.url}/backups`)
  const row = page.getByRole('listitem').filter({ hasText: 'shop-db (Shop)' })
  await expect(row).toContainText('Check passed')
  await expect(row).toContainText('1.5 MB')
  await expect(row).toContainText('Kept in Box')

  await row.getByRole('button', { name: /^Restore the backup of shop-db/ }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('Restore the database shop-db?')
  await expect(question).toContainText('31')
  await expect(question).toContainText('2026')
  await expect(question).toContainText('since then is no longer in shop-db')
  await question.getByRole('button', { name: 'Cancel' }).click()
  await expect(question).toBeHidden()
  expect(changes).toEqual([])

  await row.getByRole('button', { name: /^Restore the backup of shop-db/ }).click()
  await question.getByRole('button', { name: 'Restore shop-db' }).click()
  await expect(row).toContainText('Restoring')
  await expect(question).toBeHidden()
  await expect(row.getByRole('button', { name: /^Restore/ })).toHaveCount(0)
  expect(changes).toEqual([{ request: 'POST /backups/bkp_1/restore', body: null }])
})

test('a broken backup warns, and can be checked again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const broken = { ...backup, verify_result: 'A table is missing.' }
  const changes = await standIn(page, { backups: [broken] })
  await page.goto(`${podnest.url}/backups`)
  const row = page.getByRole('listitem').filter({ hasText: 'shop-db (Shop)' })
  await expect(row).toContainText('Check failed: A table is missing.')
  await expect(row).toContainText('Checked on')
  await expect(row.getByRole('alert')).toContainText('Do not rely on this backup')

  await row.getByRole('button', { name: /^Check the backup of shop-db/ }).click()
  await expect(row).toContainText('Checking')
  await expect(row.getByRole('button', { name: /^Check the backup/ })).toHaveCount(0)
  expect(changes).toEqual([{ request: 'POST /backups/bkp_1/verify', body: null }])
})

test('a database that is too broken to be copied can be restored without a copy', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const broken = { ...backup, restore: { state: 'failed', error: 'It does not answer.' } }
  const changes = await standIn(page, { backups: [broken] })
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByText('Restore failed: It does not answer.')).toBeVisible()
  await page.getByRole('button', { name: /^Restore the backup/ }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('saved first')
  await question.getByLabel('Do not save the data of now first').check()
  await expect(question).toContainText('lost for good')
  await question.getByRole('button', { name: 'Restore shop-db' }).click()
  await expect(question).toBeHidden()
  expect(changes).toEqual([
    { request: 'POST /backups/bkp_1/restore?without_copy=true', body: null },
  ])
})

test('a backup can be made now, and deleted after a question', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const failed = { ...backup, id: 'bkp_0', state: 'failed', error: 'The disk is full.' }
  const changes = await standIn(page, { backups: [backup, failed] })
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByText('Failed: The disk is full.')).toBeVisible()
  await page.getByRole('button', { name: 'Back up now' }).click()
  await page
    .getByRole('form', { name: 'Back up now' })
    .getByRole('button', { name: 'Back up now' })
    .click()
  await expect(page.getByText('Waiting')).toBeVisible()
  await page
    .getByRole('listitem')
    .filter({ hasText: 'The disk is full.' })
    .getByRole('button', { name: /^Delete/ })
    .click()
  await expect(page.getByRole('dialog')).toContainText('Delete the backup of shop-db (Shop)?')
  await page.getByRole('button', { name: 'Delete backup' }).click()
  await expect(page.getByText('The disk is full.')).toHaveCount(0)
  expect(changes).toEqual([
    { request: 'POST /backups', body: { service_id: 'svc_1', store_id: 'sto_1' } },
    { request: 'DELETE /backups/bkp_0', body: null },
  ])
})

test('a plan is made, changed, switched off and deleted', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const changes = await standIn(page, { plans: [] })
  await page.goto(`${podnest.url}/backups/plans`)
  await expect(page.getByText('nothing is backed up by itself')).toBeVisible()
  await page.getByRole('button', { name: 'New plan' }).click()
  await page.getByLabel('How often').selectOption('Every week')
  await page.getByLabel('Day', { exact: true }).selectOption('Sunday')
  await page.getByLabel('Time', { exact: true }).fill('22:15')
  await page.getByLabel('Time zone').fill('UTC')
  await page.getByRole('button', { name: 'Create plan' }).click()
  const row = page.getByRole('listitem').filter({ hasText: 'shop-db (Shop)' })
  await expect(row).toContainText('Every Sunday at 22:15 (UTC)')

  await row.getByRole('button', { name: /^Change/ }).click()
  await page.getByLabel('How many to keep').fill('')
  await page.getByRole('button', { name: 'Save' }).click()
  await row.getByRole('button', { name: /^Switch off/ }).click()
  await expect(row).toContainText('Switched off')
  await row.getByRole('button', { name: /^Delete/ }).click()
  await expect(
    page.getByText('The backup plan of shop-db (Shop) was deleted. Its backups stay.'),
  ).toBeVisible()
  await expect(row).toHaveCount(0)
  expect(changes).toEqual([
    {
      request: 'POST /backup-plans',
      body: {
        service_id: 'svc_1',
        store_id: 'sto_1',
        schedule: '15 22 * * 0',
        time_zone: 'UTC',
        keep_count: 7,
        keep_days: null,
      },
    },
    { request: 'PATCH /backup-plans/pln_2', body: { keep_count: 0 } },
    { request: 'PATCH /backup-plans/pln_2', body: { enabled: false } },
    { request: 'DELETE /backup-plans/pln_2', body: null },
  ])
})

test('a place keeps its saved password secret, and asks for it after a move', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const changes = await standIn(page, {})
  await page.goto(`${podnest.url}/backups/stores`)
  const row = page.getByRole('listitem').filter({ hasText: 'Box' })
  await expect(row).toContainText('a.example.com')
  await expect(row).toContainText('saved')
  await row.getByRole('button', { name: 'Change Box' }).click()
  const password = page.getByRole('textbox', { name: 'Password (optional)' })
  await expect(password).toHaveValue('')
  await page.getByLabel('Server').fill('b.example.com')
  await page.getByRole('button', { name: 'Save' }).click()
  expect(changes).toEqual([])
  await page.getByLabel('Password', { exact: true }).fill('again')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(row.getByRole('button', { name: 'Change Box' })).toBeVisible()

  await page.getByRole('button', { name: 'Add a place' }).click()
  await expect(page.getByLabel('Kind').getByRole('option')).toHaveText(['SFTP (experimental)'])
  await page.getByLabel('Name', { exact: true }).fill('Second')
  await page.getByLabel('Server').fill('c.example.com')
  await page.getByLabel('Private key').fill('line 1\nline 2\n')
  await page.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(page.getByRole('listitem').filter({ hasText: 'Second' })).toBeVisible()
  expect(changes).toEqual([
    {
      request: 'PATCH /backup-stores/sto_1',
      body: { settings: { host: 'b.example.com', password: 'again' } },
    },
    {
      request: 'POST /backup-stores',
      body: expect.objectContaining({
        kind: 'sftp',
        name: 'Second',
        settings: { host: 'c.example.com', private_key: 'line 1\nline 2\n' },
      }),
    },
  ])
})

test('the backup pages fit on a phone', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await standIn(page, {})
  await page.setViewportSize({ width: 360, height: 740 })
  for (const path of ['/backups', '/backups/plans', '/backups/stores']) {
    await page.goto(`${podnest.url}${path}`)
    await expect(page.getByRole('listitem').first()).toBeVisible()
    const width = await page.evaluate(() => document.documentElement.scrollWidth)
    expect(width, path).toBeLessThanOrEqual(360)
  }
})

test('someone who may only look sees no button that changes something', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await standIn(page, {})
  const me = await (await page.request.get(new URL('/api/v1/me', page.url()).href)).json()
  me.teams[0].permissions = ['*.read']
  await page.route(/\/api\/v1\/me$/, (route) => route.fulfill({ json: me }))
  for (const path of ['/backups', '/backups/plans', '/backups/stores']) {
    await page.goto(`${podnest.url}${path}`)
    await expect(page.getByRole('listitem').first()).toBeVisible()
    await expect(page.getByRole('main').getByRole('button'), path).toHaveCount(0)
  }
})

test('who may change backups but not restore them sees no restore button', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await standIn(page, {})
  const me = await (await page.request.get(new URL('/api/v1/me', page.url()).href)).json()
  me.teams[0].permissions = ['*.read', 'backups.update', 'backups.delete']
  await page.route(/\/api\/v1\/me$/, (route) => route.fulfill({ json: me }))
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByRole('button', { name: /^Delete the backup/ })).toBeVisible()
  await expect(page.getByRole('button', { name: /^Restore the backup/ })).toHaveCount(0)
})

test('the real server saves, changes, deletes and brings back a place', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  // The list of kinds is another area's route.
  const local = { ...sftp, id: 'local', name: 'Folder on this server', experimental: false }
  const folder = { id: 'folder', name: 'Folder', help: 'A folder.', secret: false, required: true }
  const items = [{ ...local, fields: [folder] }]
  await page.route(/\/api\/v1\/providers/, (route) =>
    route.fulfill({ json: { items, next: null } }),
  )
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByText('There are no backups yet.')).toBeVisible()
  await page.getByRole('link', { name: 'Plans' }).click()
  await expect(page.getByText('nothing is backed up by itself')).toBeVisible()
  await page.getByRole('link', { name: 'Where they are kept' }).click()

  await page.getByRole('button', { name: 'Add a place' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Second disk')
  await page.getByLabel('Folder', { exact: true }).fill('/mnt/backups')
  await page.getByRole('button', { name: 'Add', exact: true }).click()
  const row = page.getByRole('listitem').filter({ hasText: 'Second disk' })
  await expect(row).toContainText('/mnt/backups')

  await row.getByRole('button', { name: 'Change Second disk' }).click()
  await page.getByLabel('Folder', { exact: true }).fill('/mnt/other')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(row).toContainText('/mnt/other')

  await row.getByRole('button', { name: 'Delete Second disk' }).click()
  await expect(row).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(row).toContainText('/mnt/other')
})
