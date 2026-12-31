import type { Page } from '@playwright/test'
import { expect, setUp, test, type Podnest } from './podnest.ts'

test.beforeEach(({ page }) => {
  page.on('console', (message) => {
    const expected = /Failed to load resource/.test(message.text())
    expect.soft(message.type() === 'error' && !expected, message.text()).toBe(false)
  })
  page.on('pageerror', (error) => expect.soft(error, String(error)).toBeUndefined())
})

async function openOlder(page: Page, podnest: Podnest) {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { origin: podnest.url }
  const send = async (path: string, data: object) => {
    const answer = await page.request.post(api + path, { data, headers })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const me = await get('/me')
  const project = await send('/projects', {
    team_id: me.teams[0].id,
    name: 'My Shop',
  })
  const { items } = await get(`/environments?project_id=${project.id}`)
  const source = { kind: 'image', repo: 'nginx' }
  const app = {
    environment_id: items[0].id,
    name: 'Shop',
    kind: 'app',
    source,
  }
  const { id } = await send('/services', app)
  await page.goto(`${podnest.url}/projects/${project.id}/apps/${id}/logs`)
  return async () => {
    await page.getByRole('button', { name: 'Older logs' }).click()
    return page.getByRole('region', { name: 'Keeping logs' })
  }
}

test('keeping logs is switched on, changed, taken back and off', async ({ page, podnest }) => {
  const open = await openOlder(page, podnest)
  const keeping = await open()
  await expect(keeping.getByText('Off', { exact: true })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Log lines' })).toHaveCount(0)

  await keeping.getByRole('button', { name: 'Keep logs' }).click()
  const window = page.getByRole('dialog')
  await window.getByLabel('Keep lines for').selectOption('14 days')
  await window.getByRole('button', { name: 'Keep logs' }).click()
  await expect(keeping.getByRole('heading')).toHaveText('Kept for 14 days')
  await expect(page.getByText('Nothing is saved yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(keeping.getByText('Off', { exact: true })).toBeVisible()

  await keeping.getByRole('button', { name: 'Keep logs' }).click()
  await window.getByRole('button', { name: 'Keep logs' }).click()
  await expect(keeping.getByRole('heading')).toContainText('Kept for')
  await keeping.getByRole('button', { name: 'Change' }).click()
  await window.getByRole('button', { name: 'Switch off' }).click()
  await expect(keeping.getByText('Off', { exact: true })).toBeVisible()
})

const NOW = Date.now()
const MINUTE = 60_000
const line = (n: number, deploy_number: number, text = `GET /products/${n} 200`) => ({
  at_ms: NOW - n * MINUTE,
  source: 'shop',
  stream: n % 9 === 4 ? 'err' : 'out',
  text,
  deploy_id: `dep_${deploy_number}`,
  deploy_number,
})
const some = (from: number, to: number, deploy: number) =>
  Array.from({ length: to - from }, (_, at) => line(from + at, deploy))

/** Stands in for the saved lines, and notes what the page asks for. */
async function standIn(page: Page) {
  const asked: URLSearchParams[] = []
  const kept = {
    on: true,
    days: 7,
    most_days: 30,
    most_bytes: 100 * 1024 * 1024,
  }
  let bytes = 12 * 1024 * 1024
  await page.route(/\/old-logs$/, (route) => {
    if (route.request().method() === 'DELETE') bytes = 0
    return route.fulfill({ json: { ...kept, bytes, disk_full: false } })
  })
  await page.route(/\/old-logs\/lines/, (route) => {
    const query = new URL(route.request().url()).searchParams
    asked.push(query)
    if (bytes === 0)
      return route.fulfill({
        json: { items: [], next: null, searched_to: null },
      })
    if (query.get('search') === 'rare') {
      const pages = asked.filter((one) => one.get('search') === 'rare').length
      const found = pages < 3 ? [] : [line(900, 9, 'a \u001b[31mrare\u001b[0m problem')]
      const next = pages < 3 ? `rare.${pages}` : null
      const json = {
        items: found,
        next,
        searched_to: NOW - pages * 300 * MINUTE,
      }
      return route.fulfill({ json })
    }
    const json = query.get('after')
      ? {
          items: some(200, 260, 11),
          next: null,
          searched_to: NOW - 260 * MINUTE,
        }
      : {
          items: some(0, 200, 12),
          next: 'a.1',
          searched_to: NOW - 200 * MINUTE,
        }
    return route.fulfill({ json })
  })
  return asked
}

test('older lines are read, searched and deleted', async ({ page, podnest }) => {
  const open = await openOlder(page, podnest)
  const asked = await standIn(page)
  const keeping = await open()
  await expect(keeping.getByText('12 MB of 100 MB')).toBeVisible()
  const lines = page.getByRole('region', { name: 'Log lines' })
  await expect(lines.getByText('GET /products/0 200')).toBeVisible()
  await expect(page.getByText(/^200 lines, back to/)).toBeVisible()

  // Older lines that come on top must not move what someone reads.
  await lines.evaluate((box) => box.scrollTo(0, 100))
  const read = lines.getByText('GET /products/190 200')
  await expect(page.getByRole('button', { name: 'Jump to newest' })).toBeVisible()
  const before = await read.boundingBox()
  await page.getByRole('button', { name: 'Go further back' }).click()
  await expect(page.getByText('260 lines, all searched')).toBeVisible()
  expect((await read.boundingBox())?.y).toBe(before?.y)
  await expect(lines.getByText('Deploy 12').first()).toBeVisible()
  await lines.evaluate((box) => box.scrollTo(0, 0))
  await expect(lines.getByText('Deploy 11').first()).toBeVisible()
  await expect(lines.getByText('GET /products/259 200')).toBeVisible()

  // The page goes on by itself until it finds something.
  await page.getByLabel('Search older logs').fill('rare')
  await expect(lines.getByRole('listitem')).toHaveCount(1)
  await expect(lines.getByRole('listitem')).toContainText('a rare problem')
  await expect(lines.locator('mark')).toHaveText('rare')
  // Only what was typed to the end was asked for.
  expect(new Set(asked.map((query) => query.get('search')))).toEqual(new Set([null, 'rare']))

  await page.getByLabel('Search older logs').fill('')
  await page.getByLabel('Output').selectOption('Error output')
  await page.getByLabel('Time').selectOption('Choose a time')
  // A day alone means from its first minute on.
  await page.getByRole('button', { name: 'From: Any day' }).click()
  await page.getByRole('button', { name: 'Today' }).click()
  const today = new Date()
  today.setHours(0, 0, 0, 0)
  const from = (time: number) => ({ stream: 'err', from: String(time) })
  const last = expect.poll(() => Object.fromEntries(asked.at(-1) ?? []))
  await last.toMatchObject(from(today.getTime()))
  await page.getByLabel('From, time').fill('10:30')
  await last.toMatchObject(from(today.setHours(10, 30)))

  const download = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Download these lines' }).click()
  expect((await download).suggestedFilename()).toMatch(/^shop-older/)

  await keeping.getByRole('button', { name: 'Delete saved lines' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete saved lines' }).click()
  await expect(keeping.getByText('0 KB of 100 MB')).toBeVisible()
  await expect(lines.getByRole('listitem')).toHaveCount(0)
})
