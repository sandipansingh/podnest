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
  database: { engine: 'postgres', engine_name: 'PostgreSQL', version: '18', state: 'running' },
}
const spare = { ...service, id: 'svc_2', name: 'spare-db', slug: 'spare-db' }
const blog = { ...service, id: 'svc_3', kind: 'app', name: 'blog', slug: 'blog', database: null }
const empty = { ...blog, id: 'svc_4', name: 'no-files', slug: 'no-files' }
const shop = { ...blog, id: 'svc_5', kind: 'compose', name: 'shop', slug: 'shop' }
const offline = 'It is offline while its volumes are copied, so choose an hour with few visitors.'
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
async function standIn(
  page: Page,
  start: {
    stores?: Item[]
    plans?: Item[]
    backups?: Item[]
    services?: Item[]
    recovery?: string
    /** What the server says about a change of a plan. */
    lost?: string
  },
) {
  const changes: Change[] = []
  const me = await (await page.request.get(new URL('/api/v1/me', page.url()).href)).json()
  const team_id = me.teams[0].id
  const lists: Record<string, Item[]> = {
    'backup-stores': (start.stores ?? [store]).map((item) => ({ ...item, team_id })),
    'backup-plans': start.plans ?? [plan],
    backups: start.backups ?? [backup],
    providers: [sftp, { ...sftp, kind: 'git', id: 'gitlab', name: 'GitLab' }],
    services: start.services ?? [service],
    projects: [{ id: 'prj_1', team_id, name: 'Shop', slug: 'shop', created_at: at }],
  }
  // The server allows this only to the first team.
  await page.route(/\/api\/v1\/backup-recovery$/, (route) =>
    start.recovery
      ? route.fulfill({ json: { state: start.recovery, file_made_at: null } })
      : route.fulfill({ status: 403, json: { error: { code: 'not_allowed', message: 'No.' } } }),
  )
  const pattern =
    /\/api\/v1\/(backup-stores|backup-plans|backups|providers|services|projects)(\/|\?|$)/
  await page.route(pattern, async (route) => {
    const request = route.request()
    const [name = '', id] = new URL(request.url()).pathname.replace('/api/v1/', '').split('/')
    const items = lists[name] ?? []
    if (request.method() === 'GET') {
      if (request.url().endsWith('/volumes')) {
        const kept = { id: 'vol_1', name: 'uploads', path: '/data', kind: 'volume' }
        return route.fulfill({ json: { items: id === empty.id ? [] : [kept], next: null } })
      }
      if (id) return route.fulfill({ json: items.find((item) => item.id === id) })
      return route.fulfill({ json: { items, next: null } })
    }
    const path = new URL(request.url()).pathname.replace('/api/v1', '')
    const body = request.postDataJSON()
    const { search, searchParams } = new URL(request.url())
    if (searchParams.get('plan') === 'true') {
      const into = searchParams.get('into')
      if (body?.service_id === empty.id) {
        const error = { code: 'conflict', message: 'It has no volumes on the server.' }
        return route.fulfill({ status: 409, json: { error } })
      }
      const warnings = into
        ? [`All data in ${into} is replaced.`]
        : [blog.id, shop.id].includes(body?.service_id) && !body.part
          ? [offline]
          : name === 'backup-plans' && id && start.lost
            ? [start.lost]
            : []
      return route.fulfill({
        json: { plan_id: null, change: { before: null, after: {}, warnings } },
      })
    }
    // Has a test of its own.
    if (!path.endsWith('/check'))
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
    if (path.endsWith('/stop')) {
      const ended = { state: 'failed', error: 'It was stopped by a person.' }
      lists[name] = items.map((item) => (item.id === id ? { ...item, ...ended } : item))
    }
    const made = path === '/backup-stores' ? 'sto_2' : 'new'
    return route.fulfill({ json: { id: id ?? made, finished: true, audit_event_id: 'evt_1' } })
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
  await expect(row).toContainText('kept in Box')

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

test('a backup that a plan makes appears by itself', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const backups: Item[] = []
  await standIn(page, { backups })
  await page.clock.install()
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByText('There are no backups yet.')).toBeVisible()
  backups.push(backup)
  await page.clock.fastForward(31_000)
  await expect(page.getByText('Check passed')).toBeVisible()
})

test('a restore that worked says so', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const restored = { ...backup, restore: { state: 'done', finished_at: at } }
  await standIn(page, { backups: [restored] })
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByText(/^Restored on /)).toBeVisible()
})

test('a backup and its plan name what they leave out', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const left_out = ['the database reports', 'the user reader']
  await standIn(page, {
    backups: [
      { ...backup, left_out },
      { ...backup, id: 'bkp_0', left_out: [] },
    ],
    plans: [{ ...plan, left_out }],
  })
  const text = 'Not in it: the database reports and the user reader.'
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByText(text)).toHaveCount(1)
  await page.goto(`${podnest.url}/backups/plans`)
  await expect(page.getByText(text)).toBeVisible()
})

test('a broken backup warns, and can be checked again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const broken = { ...backup, verify_result: 'A table is missing.' }
  const changes = await standIn(page, { backups: [broken] })
  await page.goto(`${podnest.url}/backups`)
  const row = page.getByRole('listitem').filter({ hasText: 'shop-db (Shop)' })
  await expect(row).toContainText('Check failed: A table is missing.')
  await expect(row.getByRole('alert')).toContainText('Do not rely on this backup')

  // It is not offered like a good one, but nobody is kept from it.
  await expect(row.getByRole('button', { name: /^Restore the backup/ })).toHaveCount(0)
  await row.getByRole('button', { name: /^More for the backup of shop-db/ }).click()
  await expect(row.getByRole('button', { name: 'Restore anyway' })).toBeVisible()
  await row.getByRole('button', { name: 'Check now' }).click()
  await expect(row).toContainText('Checking')
  await row.getByRole('button', { name: /^More/ }).click()
  await expect(row.getByRole('button', { name: 'Delete' })).toBeVisible()
  await expect(row.getByRole('button', { name: 'Check now' })).toHaveCount(0)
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
  await page.getByRole('button', { name: 'Start backup' }).click()
  await expect(page.getByText('Waiting')).toBeVisible()
  const row = page.getByRole('listitem').filter({ hasText: 'The disk is full.' })
  await row.getByRole('button', { name: /^More/ }).click()
  await row.getByRole('button', { name: 'Delete' }).click()
  await expect(page.getByRole('dialog')).toContainText('Delete the backup of shop-db (Shop)?')
  await page.getByRole('button', { name: 'Delete backup' }).click()
  await expect(page.getByText('The disk is full.')).toHaveCount(0)
  expect(changes).toEqual([
    { request: 'POST /backups', body: { service_id: 'svc_1', store_id: 'sto_1' } },
    { request: 'DELETE /backups/bkp_0', body: null },
  ])
})

test('a backup that runs is stopped after a question', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const long = { ...backup, id: 'bkp_0', service_id: blog.id, state: 'running', verified_at: null }
  const changes = await standIn(page, { backups: [long, backup], services: [service, blog] })
  await page.goto(`${podnest.url}/backups`)
  await page.getByRole('button', { name: /^Stop the backup of blog/ }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('it runs again after a few seconds')
  await question.getByRole('button', { name: 'Stop backup' }).click()
  await expect(question).toHaveCount(0)
  await expect(page.getByText('Failed: It was stopped by a person.')).toBeVisible()
  expect(changes).toEqual([{ request: 'POST /backups/bkp_0/stop', body: null }])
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
  const row = page.getByRole('row').filter({ hasText: 'shop-db (Shop)' })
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
        keep_daily: null,
        keep_weekly: null,
        keep_monthly: null,
      },
    },
    { request: 'PATCH /backup-plans/pln_2?plan=false', body: { keep_count: 0 } },
    { request: 'PATCH /backup-plans/pln_2', body: { enabled: false } },
    { request: 'DELETE /backup-plans/pln_2', body: null },
  ])
})

test('a plan gets an address to call, which is not shown again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const calling = { ...plan, id: 'pln_2', service_id: 'svc_2', calls: true }
  const changes = await standIn(page, { plans: [plan, calling], services: [service, spare] })
  await page.goto(`${podnest.url}/backups/plans`)
  const change = (name: string) =>
    page.getByRole('row').filter({ hasText: name }).getByRole('button', { name: /^Change/ }).click()
  const address = page.getByLabel('Address to call after each good backup')
  await change('shop-db (Shop)')
  await address.fill('https://hc-ping.com/token')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(address).toHaveCount(0)
  await change('spare-db (Shop)')
  await expect(address).toHaveValue('')
  await expect(address).toHaveAttribute('placeholder', 'An address is saved')
  await page.getByLabel('Call no address any more').check()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByLabel('Call no address any more')).toHaveCount(0)
  expect(changes).toEqual([
    { request: 'PATCH /backup-plans/pln_1', body: { call_url: 'https://hc-ping.com/token' } },
    { request: 'PATCH /backup-plans/pln_2', body: { call_url: '' } },
  ])
})

test('a plan keeps some by day, week and month, and shows first what goes', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const lost = '2 backups are deleted soon after this, and Undo does not bring them back.'
  const changes = await standIn(page, { lost })
  await page.goto(`${podnest.url}/backups/plans`)
  const row = page.getByRole('row').filter({ hasText: 'shop-db (Shop)' })
  await row.getByRole('button', { name: /^Change/ }).click()
  await page.getByLabel('Which ones to keep').selectOption('Some by day, week and month')
  await expect(page.getByText('at most 17')).toBeVisible()
  await page.getByLabel('Months').fill('')
  await expect(page.getByText('at most 11')).toBeVisible()
  await page.getByRole('button', { name: 'Save' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText(lost)
  expect(changes).toEqual([])
  // Nothing that was filled in is lost.
  await question.getByRole('button', { name: 'Cancel' }).click()
  await expect(page.getByLabel('Weeks')).toHaveValue('4')
  await page.getByRole('button', { name: 'Save' }).click()
  await question.getByRole('button', { name: 'Save anyway' }).click()
  await expect(question).toBeHidden()
  await expect(row).toContainText('7 daily and 4 weekly')
  const body = { keep_count: 0, keep_daily: 7, keep_weekly: 4 }
  expect(changes).toEqual([{ request: 'PATCH /backup-plans/pln_1?plan=false', body }])
})

test('a place keeps its saved password secret, and asks for it after a move', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const changes = await standIn(page, {})
  await page.goto(`${podnest.url}/backups/stores`)
  const row = page.getByRole('row').filter({ hasText: 'Box' })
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
  await expect(page.getByRole('row').filter({ hasText: 'Second' })).toBeVisible()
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

test('a place is tried when it is new, when it changed, and when somebody asks', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await standIn(page, {})
  const refused = 'This place does not work yet. The bucket "backups" does not exist.'
  let answer: { status?: number; json: unknown } = {
    status: 409,
    json: { error: { code: 'conflict', message: refused } },
  }
  const asked: string[] = []
  await page.route(/\/backup-stores\/[^/]+\/check$/, (route) => {
    asked.push(new URL(route.request().url()).pathname.replace('/api/v1/backup-stores/', ''))
    return route.fulfill(answer)
  })
  await page.goto(`${podnest.url}/backups/stores`)

  await page.getByRole('button', { name: 'Add a place' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Second')
  await page.getByLabel('Server').fill('c.example.com')
  await page.getByLabel('Private key').fill('a key')
  await page.getByRole('button', { name: 'Add', exact: true }).click()
  const second = page.getByRole('row').filter({ hasText: 'Second' })
  await expect(second.getByRole('status')).toHaveText(refused)

  answer = { json: { id: 'sto_2', finished: false, audit_event_id: 'evt_1' } }
  await second.getByRole('button', { name: 'Check Second' }).click()
  await expect(second.getByRole('status')).toContainText('No answer after 15 seconds')
  answer = { json: { id: 'sto_2', finished: true, audit_event_id: 'evt_1' } }
  await second.getByRole('button', { name: 'Check Second' }).click()
  await expect(second.getByRole('status')).toHaveText('It works.')
  expect(asked).toEqual(['sto_2/check', 'sto_2/check', 'sto_2/check'])

  // A new name changes nothing about the place, a new address does.
  const box = page.getByRole('row').filter({ hasText: 'example.com' }).first()
  await box.getByRole('button', { name: 'Change Box' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Attic')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(box).toContainText('Attic')
  expect(asked).toHaveLength(3)
  await box.getByRole('button', { name: 'Change Attic' }).click()
  await page.getByLabel('Server').fill('b.example.com')
  await page.getByLabel('Password', { exact: true }).fill('again')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(box.getByRole('status')).toHaveText('It works.')
  expect(asked.at(-1)).toBe('sto_1/check')
})

test('the backup pages fit on a phone', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await standIn(page, {})
  await page.setViewportSize({ width: 360, height: 740 })
  for (const path of ['/backups', '/backups/plans', '/backups/stores']) {
    await page.goto(`${podnest.url}${path}`)
    await expect(
      page
        .getByRole('main')
        .getByText(/shop-db|Box/)
        .first(),
    ).toBeVisible()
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
    await expect(
      page
        .getByRole('main')
        .getByText(/shop-db|Box/)
        .first(),
    ).toBeVisible()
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
  await page.getByRole('button', { name: /^More for the backup/ }).click()
  await expect(page.getByRole('button', { name: 'Delete' })).toBeVisible()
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
  const row = page.getByRole('row').filter({ hasText: 'Second disk' })
  await expect(row).toContainText('/mnt/backups')

  await row.getByRole('button', { name: 'Change Second disk' }).click()
  await page.getByLabel('Folder', { exact: true }).fill('/mnt/other')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(row).toContainText('/mnt/other')

  await row.getByRole('button', { name: 'Remove Second disk' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Remove place' }).click()
  await expect(row).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(row).toContainText('/mnt/other')
})

test('the page of a database has its backups and its plan', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const changes = await standIn(page, { plans: [] })
  await page.goto(`${podnest.url}/databases/svc_1/backups`)
  await expect(page.getByText('Nothing is backed up by itself')).toBeVisible()
  await expect(page.getByRole('list', { name: 'Backups' })).toContainText('kept in Box')
  await page.getByRole('button', { name: 'Make a plan' }).click()
  await page.getByLabel('Time zone').fill('UTC')
  await page.getByRole('button', { name: 'Create plan' }).click()
  await expect(page.getByRole('button', { name: 'Edit plan' })).toBeVisible()

  await page.getByRole('button', { name: 'Back up now' }).click()
  await page.getByRole('button', { name: 'Start backup' }).click()
  await expect(page.getByText('Waiting')).toBeVisible()
  expect(changes).toEqual([
    { request: 'POST /backup-plans', body: expect.objectContaining({ service_id: 'svc_1' }) },
    { request: 'POST /backups', body: { service_id: 'svc_1', store_id: 'sto_1' } },
  ])
})

test('Podnest itself is backed up, and says what is missing to come back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const own = { ...backup, id: 'bkp_9', service_id: null, of_podnest: true }
  const changes = await standIn(page, { backups: [own], recovery: 'no_backup' })
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByText('Not safe yet')).toBeVisible()
  const row = page.getByRole('list', { name: 'Backups', exact: true }).getByRole('listitem')
  await expect(row).toContainText('Podnest itself')
  await expect(row.getByRole('button', { name: /^Restore/ })).toHaveCount(0)

  await page.getByRole('button', { name: 'Back up Podnest' }).click()
  await page.getByRole('button', { name: 'Create plan' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(changes).toEqual([
    { request: 'POST /backup-plans', body: expect.objectContaining({ service_id: 'podnest' }) },
  ])
})

test('the steps for a lost server are shown while the recovery file is missing', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await standIn(page, { recovery: 'no_file' })
  await page.goto(`${podnest.url}/backups`)
  await page.getByRole('button', { name: 'Make the recovery file' }).click()
  await expect(page.getByRole('textbox', { name: 'Run this on the server, as root' })).toHaveValue(
    'podnest-admin recovery-file recovery-file.txt',
  )
  // The same file, or the second command does not work.
  await expect(page.getByRole('textbox', { name: 'Run this there, with your file' })).toHaveValue(
    'podnest-admin restore-server recovery-file.txt',
  )
  await expect(page.getByText('Do not create an account on it first')).toBeVisible()
})

test('the volumes of an app are backed up, with a warning that it is offline', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const changes = await standIn(page, { services: [service, blog, empty], plans: [], backups: [] })
  await page.goto(`${podnest.url}/backups`)
  await page.getByRole('button', { name: 'Back up now' }).first().click()
  const window = page.getByRole('dialog')
  const what = window.getByLabel('What to back up')
  await what.selectOption('no-files (Shop)')
  await expect(window.getByRole('alert')).toContainText('It has no volumes')
  await expect(window.getByRole('button', { name: 'Start backup' })).toBeDisabled()
  await what.selectOption('blog (Shop)')
  await expect(window).toContainText(offline)
  await window.getByRole('button', { name: 'Start backup' }).click()
  await expect(window).toBeHidden()

  await page.goto(`${podnest.url}/backups/plans`)
  await page.getByRole('button', { name: 'New plan' }).click()
  await what.selectOption('blog (Shop)')
  await expect(window).toContainText(offline)
  await window.getByRole('button', { name: 'Create plan' }).click()
  await expect(page.getByRole('row').filter({ hasText: 'blog (Shop)' })).toBeVisible()
  expect(changes).toEqual([
    { request: 'POST /backups', body: { service_id: 'svc_3', store_id: 'sto_1' } },
    { request: 'POST /backup-plans', body: expect.objectContaining({ service_id: 'svc_3' }) },
  ])
})

test('the page of an app has the backups of its volumes', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await standIn(page, { services: [blog, empty], plans: [], backups: [] })
  await page.goto(`${podnest.url}/projects/prj_1/apps/svc_3/backups`)
  await expect(page.getByText('There is no backup of its volumes yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Back up now' }).click()
  await expect(page.getByRole('dialog')).toContainText(offline)

  await page.goto(`${podnest.url}/projects/prj_1/apps/svc_4/backups`)
  await expect(page.getByText('It has no volumes, so there are no files')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Back up now' })).toHaveCount(0)
})

test('a database inside a project is backed up and restored on its own', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const whole = { ...plan, id: 'pln_5', service_id: shop.id }
  const changes = await standIn(page, {
    services: [shop, blog],
    plans: [whole],
    backups: [{ ...backup, service_id: shop.id, part: 'db' }],
  })
  const databases = [{ name: 'db', engine: 'PostgreSQL' }]
  await page.route(/\/api\/v1\/compose\/svc_5\/databases$/, (route) =>
    route.fulfill({ json: { items: databases, next: null } }),
  )
  await page.route(/\/api\/v1\/compose\/svc_5\/services$/, (route) =>
    route.fulfill({ json: { items: [], next: null } }),
  )
  await page.goto(`${podnest.url}/compose/svc_5/backups`)
  await expect(page.getByText('Only the database db, On schedule')).toBeVisible()
  await page.getByRole('button', { name: 'Back up now' }).click()
  const window = page.getByRole('dialog')
  await expect(window).toContainText(offline)
  const part = window.getByLabel('What of it')
  await part.selectOption('Only the database db (PostgreSQL), while everything runs')
  await expect(window).not.toContainText(offline)
  await window.getByRole('button', { name: 'Start backup' }).click()
  await expect(window).toBeHidden()

  // It gets a plan beside that of the whole project.
  await page.getByRole('button', { name: 'Make a plan' }).click()
  await part.selectOption({ index: 1 })
  await window.getByRole('button', { name: 'Create plan' }).click()
  await expect(window).toBeHidden()
  await page.getByRole('link', { name: 'All plans' }).click()
  await expect(page.getByRole('row').filter({ hasText: 'db in shop (Shop)' })).toBeVisible()

  await page.goto(`${podnest.url}/backups`)
  await page.getByRole('button', { name: /^Restore the backup of db in shop/ }).click()
  await expect(window).toContainText('Restore the database db in shop?')
  await expect(window).toContainText('The rest of the project keeps running.')
  await window.getByRole('button', { name: 'Restore db in shop' }).click()
  await expect(window).toBeHidden()
  expect(changes).toEqual([
    {
      request: 'POST /backups',
      body: { service_id: 'svc_5', store_id: 'sto_1', part: 'db' },
    },
    {
      request: 'POST /backup-plans',
      body: expect.objectContaining({ service_id: 'svc_5', part: 'db' }),
    },
    { request: 'POST /backups/bkp_1/restore', body: null },
  ])
})

test('a backup goes into another service, also when the first one is gone', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const old = { ...backup, id: 'bkp_0', service_id: null, made_from: 'old-db', verified_at: null }
  const changes = await standIn(page, { services: [service, spare, blog], backups: [backup, old] })
  await page.goto(`${podnest.url}/backups`)
  const rows = page.getByRole('list', { name: 'Backups', exact: true }).getByRole('listitem')
  const window = page.getByRole('dialog')
  const where = window.getByLabel('Where the data goes')

  // The menu has room below the button on no window this low.
  await page.setViewportSize({ width: 1280, height: 480 })
  const first = rows.filter({ hasText: 'shop-db' })
  await first.getByRole('button', { name: /^More/ }).click()
  const elsewhere = first.getByRole('button', { name: 'Restore into another service' })
  await expect(elsewhere).toBeInViewport({ ratio: 1 })
  await elsewhere.click()
  await expect(where.getByRole('option')).toHaveText(['Choose one', 'spare-db (Shop)'])
  await window.getByRole('button', { name: 'Cancel' }).click()

  await rows
    .filter({ hasText: 'old-db (deleted)' })
    .getByRole('button', { name: /^Restore the backup/ })
    .click()
  await expect(window.getByRole('button', { name: 'Restore', exact: true })).toBeDisabled()
  await where.selectOption('spare-db (Shop)')
  await expect(window).toContainText('All data in svc_2 is replaced.')
  await expect(window).toContainText('This backup was not checked yet')
  await window.getByRole('button', { name: 'Restore into spare-db' }).click()
  await expect(window).toBeHidden()
  expect(changes).toEqual([{ request: 'POST /backups/bkp_0/restore?into=svc_2', body: null }])
})

test('a backup is downloaded after a question, and a refusal is shown', async ({
  browserName,
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await standIn(page, {})
  let allowed = false
  const asked: string[] = []
  await page.route(/\/api\/v1\/backups\/bkp_1\/download/, (route) => {
    asked.push(new URL(route.request().url()).search)
    if (!allowed) {
      const error = { code: 'conflict', message: 'The place does not answer.' }
      return route.fulfill({ status: 409, json: { error } })
    }
    return route.fulfill({ status: 204 })
  })
  await page.goto(`${podnest.url}/backups`)
  await page.getByRole('button', { name: /^More for the backup of shop-db/ }).click()
  await page.getByRole('button', { name: 'Download' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('it is not encrypted')
  await expect(question.getByText('pg_restore -f backup.sql backup.dump')).toBeVisible()
  await question.getByRole('button', { name: 'Download' }).click()
  await expect(question).toContainText('The place does not answer.')
  allowed = true
  // The browser saves it by itself. In Firefox the stand-in answers that too, and as it has no file,
  // there is no download. In the others it gets to the server.
  const file = browserName === 'firefox' ? undefined : page.waitForEvent('download')
  await question.getByRole('button', { name: 'Download' }).click()
  if (file) expect((await file).url()).toBe(`${podnest.url}/api/v1/backups/bkp_1/download`)
  await expect(question).toBeHidden()
  const checks = ['?check=true', '?check=true']
  await expect.poll(() => asked).toEqual(file ? checks : [...checks, ''])
})

test('a file becomes a backup of a database', async ({ browserName, page, podnest }) => {
  await setUp(page, podnest)
  const backups: Item[] = []
  await standIn(page, { backups })
  const sent: string[] = []
  await page.route(/\/api\/v1\/databases\/svc_1\/backup-from-file/, async (route) => {
    const { searchParams } = new URL(route.request().url())
    if (searchParams.get('plan') === 'true') {
      const warnings = ['The data in shop-db does not change yet.']
      return route.fulfill({
        json: { plan_id: null, change: { before: null, after: {}, warnings } },
      })
    }
    sent.push(`${searchParams.get('store_id')}: ${route.request().postData()}`)
    if (sent.length === 1) {
      const error = { code: 'invalid', message: 'The file is empty.', field: 'file' }
      return route.fulfill({ status: 400, json: { error } })
    }
    backups.push({ ...backup, id: 'bkp_3', reason: 'upload', state: 'queued', verified_at: null })
    return route.fulfill({ json: { id: 'bkp_3', audit_event_id: 'evt_1' } })
  })
  await page.goto(`${podnest.url}/databases/svc_1/backups`)
  await page.getByRole('button', { name: 'Load a file' }).click()
  const form = page.getByRole('dialog')
  await expect(form).toContainText('pg_dump')
  await expect(form).toContainText('does not change yet')
  const file = { name: 'old.sql', mimeType: 'text/plain', buffer: Buffer.from('SELECT 1;') }
  await form.getByLabel('File').setInputFiles(file)
  await form.getByRole('button', { name: 'Send file' }).click()
  await expect(form).toContainText('The file is empty.')
  await form.getByRole('button', { name: 'Send file' }).click()
  await expect(form).toBeHidden()
  await expect(page.getByRole('list', { name: 'Backups' })).toContainText('From a file')
  await expect(page.getByText('Waiting')).toBeVisible()
  // Playwright does not see what is in a file that WebKit sends.
  const body = browserName === 'webkit' ? 'null' : 'SELECT 1;'
  expect(sent).toEqual([`sto_1: ${body}`, `sto_1: ${body}`])
})

test('a file goes into one database of a project', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await standIn(page, { services: [shop] })
  const databases = [
    { name: 'db', engine: 'PostgreSQL' },
    { name: 'wp', engine: 'MariaDB' },
  ]
  await page.route(/\/api\/v1\/compose\/svc_5\/databases$/, (route) =>
    route.fulfill({ json: { items: databases, next: null } }),
  )
  await page.route(/\/api\/v1\/compose\/svc_5\/services$/, (route) =>
    route.fulfill({ json: { items: [], next: null } }),
  )
  const sent: string[] = []
  await page.route(/\/api\/v1\/databases\/svc_5\/backup-from-file/, async (route) => {
    const { searchParams } = new URL(route.request().url())
    if (searchParams.get('plan') === 'true') {
      const warnings = [`The data in ${searchParams.get('part')} in shop does not change yet.`]
      return route.fulfill({
        json: { plan_id: null, change: { before: null, after: {}, warnings } },
      })
    }
    sent.push(`${searchParams.get('part')}, ${searchParams.get('database')}`)
    return route.fulfill({ json: { id: 'bkp_3', audit_event_id: 'evt_1' } })
  })
  await page.goto(`${podnest.url}/compose/svc_5/backups`)
  await page.getByRole('button', { name: 'Load a file' }).click()
  const form = page.getByRole('dialog')
  await expect(form).toContainText('The data in db in shop does not change yet.')
  await expect(form).toContainText('pg_dump')
  await form.getByLabel('Into which database').selectOption('wp (MariaDB)')
  await expect(form).toContainText('The data in wp in shop does not change yet.')
  await expect(form).toContainText('mysqldump')
  await form.getByLabel('Name inside the server').fill(' blog ')
  const file = { name: 'old.sql', mimeType: 'text/plain', buffer: Buffer.from('SELECT 1;') }
  await form.getByLabel('File').setInputFiles(file)
  await form.getByRole('button', { name: 'Send file' }).click()
  await expect(form).toBeHidden()
  expect(sent).toEqual(['wp, blog'])
})

test('a place that does not work is marked, not chosen first, and removed only after a question', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const broken = { ...store, id: 'sto_0', name: 'Wrong', problem: 'There is no such folder.' }
  const changes = await standIn(page, { stores: [broken, { ...store, problem: null }], plans: [] })
  await page.goto(`${podnest.url}/backups`)
  await page.getByRole('button', { name: 'Back up now' }).click()
  const place = page.getByLabel('Where to keep it')
  await expect(place).toHaveValue('sto_1')
  await expect(place.getByRole('option')).toHaveText(['Wrong (does not work)', 'Box'])
  await place.selectOption('sto_0')
  await expect(page.getByRole('dialog')).toContainText('There is no such folder.')
  await page.goto(`${podnest.url}/backups/plans`)
  await page.getByRole('button', { name: 'New plan' }).first().click()
  await expect(place).toHaveValue('sto_1')

  await page.goto(`${podnest.url}/backups/stores`)
  const row = page.getByRole('row').filter({ hasText: 'Wrong' })
  await expect(row).toContainText('This place does not work. There is no such folder.')
  await expect(page.getByText('This place does not work.')).toHaveCount(1)
  const remove = row.getByRole('button', { name: 'Remove Wrong' })
  const question = page.getByRole('dialog')
  await remove.click()
  await expect(question).toContainText('Remove Wrong?')
  await question.getByRole('button', { name: 'Cancel' }).click()
  expect(changes).toEqual([])
  await remove.click()
  await question.getByRole('button', { name: 'Remove place' }).click()
  await expect(row).toHaveCount(0)
  expect(changes).toEqual([{ request: 'DELETE /backup-stores/sto_0', body: null }])
})
