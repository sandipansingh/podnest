import { createServer, request, type ServerResponse } from 'node:http'
import { request as httpsRequest } from 'node:https'
import type { AddressInfo } from 'node:net'
import { readFile } from 'node:fs/promises'
import type { Page } from '@playwright/test'
import { addressOf, expect, noErrors, type Podnest, setUp, test as base } from './podnest.ts'

type Stand = {
  url: string
  /** One for each connection. */
  connections: { response: ServerResponse; lastId: string | undefined }[]
}

/** Stands in for the live logs, so that a test decides what comes and when. */
const test = base.extend<{ stand: Stand }>({
  stand: async ({ browserName, podnest }, use) => {
    const connections: Stand['connections'] = []
    const server = createServer((request, response) => {
      response.writeHead(200, { 'content-type': 'text/event-stream' })
      // As the server does. Firefox says that it is connected only after the first byte.
      response.write(':\n\n')
      connections.push({ response, lastId: request.headers['last-event-id']?.toString() })
    })
    await new Promise<void>((done) => server.listen(0, '127.0.0.1', done))
    const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`
    // WebKit lets nobody lead a page to another address, so there both have the same one.
    const both = browserName === 'webkit' ? await inFront(podnest.url, url) : undefined
    if (both) podnest.url = both.url
    await use({ url: both ? `${both.url}${STAND_IN}` : url, connections })
    both?.close()
    server.closeAllConnections()
    server.close()
  },
})

const STAND_IN = '/stand-in'

/** One address for both: for `web`, and for the stand-in of the logs. */
async function inFront(web: string, stand: string) {
  const server = createServer((asked, answer) => {
    const to = asked.url === STAND_IN ? new URL(stand) : new URL(asked.url ?? '/', web)
    const ask = to.protocol === 'https:' ? httpsRequest : request
    const passed = ask(to, { method: asked.method, headers: asked.headers }, (from) => {
      answer.writeHead(from.statusCode ?? 502, from.headers)
      answer.flushHeaders()
      from.on('error', () => answer.destroy()).pipe(answer)
    })
    passed.on('error', () => answer.destroy())
    answer.on('close', () => passed.destroy())
    asked.pipe(passed)
  })
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done))
  const address = await addressOf('webkit', (server.address() as AddressInfo).port)
  return {
    url: address.url,
    close: () => {
      address.close()
      server.closeAllConnections()
      server.close()
    },
  }
}

test.beforeEach(({ page }) => {
  noErrors(page)
})

const START = Date.UTC(2026, 11, 31, 8)
const line = (n: number, text = `line ${n}`, more = {}) => {
  const data = { at_ms: START + n, source: 'shop', stream: 'out', text, ...more }
  return `id: ${n}\ndata: ${JSON.stringify(data)}\n\n`
}
const lines = (from: number, to: number) =>
  Array.from({ length: to - from }, (_, at) => line(from + at)).join('')

async function createApp(page: Page, podnest: Podnest) {
  const api = `${podnest.url}/api/v1`
  const send = async (path: string, data: object) => {
    const answer = await page.request.post(api + path, {
      data,
      headers: { origin: podnest.url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const me = await get('/me')
  const project = await send('/projects', { team_id: me.teams[0].id, name: 'My Shop' })
  const { items } = await get(`/environments?project_id=${project.id}`)
  const source = { kind: 'image', repo: 'nginx' }
  const app = await send('/services', {
    environment_id: items[0].id,
    name: 'Shop',
    kind: 'app',
    source,
  })
  return `${podnest.url}/projects/${project.id}/apps/${app.id}/logs`
}

async function openLogs(page: Page, podnest: Podnest, stand: Stand) {
  await setUp(page, podnest)
  const logs = await createApp(page, podnest)
  await page.route('**/api/v1/services/*/logs', (route) => route.continue({ url: stand.url }))
  await page.goto(logs)
  await expect(page.getByRole('heading', { name: 'Shop' })).toBeVisible()
  await expect.poll(() => stand.connections.length).toBeGreaterThan(0)
  await expect(page.getByRole('main').getByRole('status')).toContainText('Live')
}
const send = (stand: Stand, text: string) => stand.connections.at(-1)?.response.write(text)

test('an app that never ran has an empty log', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const logs = await createApp(page, podnest)
  await page.goto(logs)
  await expect(page.getByText('Nothing was written yet')).toBeVisible()
  await expect(page.getByRole('main').getByRole('status')).toContainText('Live')
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('follows new lines, and shows HTML and colors as plain text', async ({
  page,
  podnest,
  stand,
}) => {
  await openLogs(page, podnest, stand)
  const attack = '<img src=x onerror="document.title=`stolen`"><script>alert(1)</script>'
  send(stand, line(1, attack) + line(2, '\u001B[31mred\u001B[0m word'))
  const log = page.getByRole('region', { name: 'Log lines' })
  await expect(log.getByText(attack)).toBeVisible()
  await expect(log.getByText('red word', { exact: true })).toBeVisible()
  await expect(log.locator('img, script')).toHaveCount(0)
  await expect(page).toHaveTitle('Shop · Podnest')

  send(stand, lines(3, 503))
  await expect(log.getByText('line 502', { exact: true })).toBeInViewport()

  // Whoever reads further up is not pulled away.
  await log.evaluate((element) => element.scrollTo(0, 0))
  await expect(log.getByText(attack)).toBeInViewport()
  send(stand, lines(503, 600))
  await expect(page.getByText('599 lines')).toBeVisible()
  await expect(log.getByText(attack)).toBeInViewport()
  await page.getByRole('button', { name: 'Jump to newest' }).click()
  await expect(log.getByText('line 599', { exact: true })).toBeInViewport()
})

test('only a line that says it is an error is red', async ({ page, podnest, stand }) => {
  await openLogs(page, podnest, stand)
  const rows = page.getByRole('region', { name: 'Log lines' }).getByRole('listitem')
  send(stand, line(1, 'start worker processes', { stream: 'err' }))
  send(stand, line(2, 'ERROR: no route', { stream: 'err' }) + line(3, '{"level":"error"}'))
  await expect(rows).toHaveCount(3)
  await expect(rows.nth(0)).toContainText('err')
  const ground = (at: number) =>
    rows.nth(at).evaluate((element) => getComputedStyle(element).backgroundColor)
  const plain = 'rgba(0, 0, 0, 0)'
  expect(await ground(0)).toBe(plain)
  expect(await ground(1)).not.toBe(plain)
  expect(await ground(2)).not.toBe(plain)
})

test('searches, filters, pauses and downloads', async ({ page, podnest, stand }) => {
  await openLogs(page, podnest, stand)
  const log = page.getByRole('region', { name: 'Log lines' })
  send(stand, line(1, 'GET /cart') + line(2, 'POST /pay failed', { stream: 'err' }))
  send(stand, line(3, 'job done', { source: 'worker' }))
  await expect(log.getByRole('listitem')).toHaveCount(3)

  await page.getByLabel('Search').fill('get')
  await expect(log.getByRole('listitem')).toHaveCount(1)
  await expect(log.locator('mark')).toHaveText('GET')
  await expect(page.getByText('1 of 3 lines')).toBeVisible()
  await page.getByLabel('Search').fill('nothing like this')
  await expect(page.getByText('No line fits.')).toBeVisible()
  await page.getByLabel('Search').fill('')

  await page.getByLabel('Output').selectOption('Error output')
  await expect(log.getByRole('listitem')).toHaveCount(1)
  const waiting = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Download' }).click()
  const download = await waiting
  expect(download.suggestedFilename()).toMatch(/^shop-.*\.txt$/)
  expect(await readFile(await download.path(), 'utf8')).toBe(
    '2026-12-31T08:00:00.002Z shop err POST /pay failed\n',
  )
  await page.getByLabel('Output').selectOption('All output')
  await page.getByLabel('From').selectOption('worker')
  await expect(log.getByRole('listitem')).toHaveText(/job done/)
  await page.getByLabel('From').selectOption('Everywhere')

  await page.getByRole('button', { name: 'Pause' }).click()
  send(stand, line(4) + line(5))
  await expect(page.getByText('Paused, 2 new lines')).toBeVisible()
  await expect(log.getByRole('listitem')).toHaveCount(3)
  await page.getByRole('button', { name: 'Resume' }).click()
  await expect(log.getByRole('listitem')).toHaveCount(5)
})

test('a search says from when on there are lines', async ({ page, podnest, stand }) => {
  await openLogs(page, podnest, stand)
  send(stand, lines(0, 1000))
  await expect(page.getByText('1,000 lines')).toBeVisible()
  const note = page.getByText(/^The lines here start at 31 Dec, /)
  await expect(note).toBeHidden()
  await page.getByLabel('Search').fill('line 7')
  await expect(note).toBeVisible()
  await page.getByLabel('Search').fill('')
  await page.getByLabel('Time').selectOption('Last 24 hours')
  await expect(note).toBeHidden()
})

test('a search can load older lines', async ({ page, podnest, stand }) => {
  await openLogs(page, podnest, stand)
  const asked: (string | null)[] = []
  await page.route(/\/api\/v1\/services\/[^/]+\/logs\?/, (route) => {
    asked.push(new URL(route.request().url()).searchParams.get('lines'))
    return route.continue({ url: stand.url })
  })
  send(stand, lines(5000, 6000))
  await expect(page.getByText('1,000 lines')).toBeVisible()
  await page.getByLabel('Search').fill('line 4321')
  await expect(page.getByText('No line fits.')).toBeVisible()
  await page.getByRole('button', { name: 'Load older lines' }).click()
  await expect.poll(() => stand.connections.length).toBe(2)
  expect(asked).toEqual(['10000'])
  expect(stand.connections[1]?.lastId).toBeUndefined()
  // What is here stays until the others come.
  await expect(page.getByText('0 of 1,000 lines')).toBeVisible()
  send(stand, lines(0, 6000))
  await expect(page.getByText('1 of 6,000 lines')).toBeVisible()
  const log = page.getByRole('region', { name: 'Log lines' })
  await expect(log.getByText('line 4321')).toBeVisible()
  // Now the whole log is here.
  await expect(page.getByRole('button', { name: 'Load older lines' })).toBeHidden()
  send(stand, line(6000, 'line 4321 again'))
  await expect(page.getByText('2 of 6,001 lines')).toBeVisible()
})

test('what Podnest writes itself is marked once', async ({ page, podnest, stand }) => {
  await openLogs(page, podnest, stand)
  send(stand, line(1) + line(2, 'Ready', { source: 'podnest', stream: 'podnest' }))
  const log = page.getByRole('region', { name: 'Log lines' })
  await expect(log.getByRole('listitem').last()).toHaveText(/^[\d:]+podnestReady$/)
})

test('connects again after a lost connection, without lines twice', async ({
  page,
  podnest,
  stand,
}) => {
  await openLogs(page, podnest, stand)
  send(stand, lines(1, 4))
  await expect(page.getByText('3 lines')).toBeVisible()
  const before = stand.connections.length
  stand.connections.at(-1)?.response.end()
  await expect(page.getByRole('main').getByRole('status')).toContainText('Connection lost')
  await expect.poll(() => stand.connections.length).toBe(before + 1)
  expect(stand.connections.at(-1)?.lastId).toBe('3')
  send(stand, lines(1, 5) + 'event: end\ndata: {}\n\n')
  await expect(page.getByText('4 lines')).toBeVisible()
  await expect(page.getByRole('main').getByRole('status')).toContainText('The log is complete')
})

test('says why it was refused, and tries again when asked', async ({ page, podnest, stand }) => {
  await setUp(page, podnest)
  const logs = await createApp(page, podnest)
  const error = { code: 'forbidden', message: 'You need the permission logs.read.', field: null }
  let allowed = false
  await page.route('**/api/v1/services/*/logs', (route) =>
    allowed ? route.continue({ url: stand.url }) : route.fulfill({ status: 403, json: { error } }),
  )
  await page.goto(logs)
  await expect(page.getByRole('alert')).toHaveText(error.message)
  allowed = true
  await page.getByRole('button', { name: 'Try again' }).click()
  await expect(page.getByRole('main').getByRole('status')).toContainText('Live')
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('stays quick with 200,000 lines and very long ones', async ({ page, podnest, stand }) => {
  await openLogs(page, podnest, stand)
  const log = page.getByRole('region', { name: 'Log lines' })
  for (let at = 0; at < 200_000; at += 10_000) send(stand, lines(at, at + 10_000))
  await expect(log.getByText('line 199999', { exact: true })).toBeInViewport({ timeout: 20_000 })
  expect(await log.getByRole('listitem').count()).toBeLessThan(100)
  await expect(page.getByText(/older lines dropped/)).toBeVisible()

  const start = Date.now()
  await page.getByLabel('Search').fill('line 19999')
  await expect(page.getByText(/^10 of [\d,]+ lines/)).toBeVisible()
  expect(Date.now() - start).toBeLessThan(2_000)
  await page.getByLabel('Search').fill('')

  send(stand, line(200_000, `long ${'x'.repeat(250_000)} end`))
  await page.getByRole('button', { name: 'Show the whole line' }).click()
  await expect(page.getByRole('dialog').getByText(/x end$/)).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('works on a phone', async ({ page, podnest, stand }) => {
  await page.setViewportSize({ width: 375, height: 700 })
  await openLogs(page, podnest, stand)
  send(stand, lines(1, 100) + line(100, 'wide '.repeat(100)))
  await expect(page.getByText('100 lines')).toBeVisible()
  const wide = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(wide).toBeLessThanOrEqual(375)
})

test('a database has a log, but not one that is only a file', async ({ page, podnest, stand }) => {
  await setUp(page, podnest)
  await createApp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const { items } = await (await page.request.get(`${api}/environments`)).json()
  const create = async (name: string, engine: string) => {
    const answer = await page.request.post(`${api}/services`, {
      data: { environment_id: items[0].id, name, kind: 'database', database: { engine } },
      headers: { origin: podnest.url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return `${podnest.url}/databases/${(await answer.json()).id}`
  }
  const parts = page.getByRole('navigation', { name: 'Parts' })
  await page.goto(await create('Notes', 'sqlite'))
  await expect(parts.getByRole('link', { name: 'Settings' })).toBeVisible()
  await expect(parts.getByRole('link', { name: 'Logs' })).toHaveCount(0)

  await page.goto(await create('Orders', 'postgres'))
  await page.route('**/api/v1/services/*/logs', (route) => route.continue({ url: stand.url }))
  await parts.getByRole('link', { name: 'Logs' }).click()
  await expect.poll(() => stand.connections.length).toBe(1)
  send(stand, line(1, 'database system is ready') + line(2, 'STATEMENT: select 1'))
  await expect(page.getByText('database system is ready')).toBeVisible()
  await page.getByLabel('Search').fill('statement')
  await expect(page.getByText('database system is ready')).toHaveCount(0)
  const waiting = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Download' }).click()
  const file = await waiting
  expect(file.suggestedFilename()).toMatch(/^orders-.*\.txt$/)
  expect(await readFile(await file.path(), 'utf8')).toContain('STATEMENT: select 1')
})

test('a member learns why the log of a database is closed', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await createApp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const { items } = await (await page.request.get(`${api}/environments`)).json()
  const answer = await page.request.post(`${api}/services`, {
    data: {
      environment_id: items[0].id,
      name: 'Orders',
      kind: 'database',
      database: { engine: 'postgres' },
    },
    headers: { origin: podnest.url },
  })
  const { id } = await answer.json()
  await page.route('**/api/v1/me', async (route) => {
    const me = await (await route.fetch()).json()
    for (const team of me.teams) team.permissions = ['*.read']
    await route.fulfill({ json: me })
  })
  await page.goto(`${podnest.url}/databases/${id}/logs`)
  await expect(page.getByText('only people who may change the database can read it')).toBeVisible()
})

test('an app with several copies has a log for each', async ({ page, podnest, stand }) => {
  let copies = 3
  await page.route('**/api/v1/services/*/copies-now', (route) =>
    route.fulfill({ json: { copies, problem: null } }),
  )
  const asked: string[] = []
  await page.route('**/api/v1/services/*/logs?copy=*', (route) => {
    asked.push(new URL(route.request().url()).search)
    return route.continue({ url: stand.url })
  })
  await openLogs(page, podnest, stand)
  send(stand, line(1, 'from the first'))
  const log = page.getByRole('region', { name: 'Log lines' })
  await expect(log.getByText('from the first')).toBeVisible()

  const choice = page.getByRole('combobox', { name: 'Copy' })
  await expect(choice.getByRole('option')).toHaveText(['Copy 1', 'Copy 2', 'Copy 3'])
  const before = stand.connections.length
  await choice.selectOption('Copy 3')
  await expect.poll(() => stand.connections.length).toBeGreaterThan(before)
  expect(asked.at(-1)).toBe('?copy=3')
  send(stand, line(1, 'from the third'))
  await expect(log.getByText('from the third')).toBeVisible()
  await expect(log.getByText('from the first')).toHaveCount(0)

  // It is quiet, so only one is left.
  copies = 1
  await page.reload()
  await expect(page.getByRole('main').getByRole('status')).toContainText('Live')
  await expect(choice).toHaveCount(0)
})
