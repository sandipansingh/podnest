import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** Calls the API as the person who is signed in on the page. */
async function call(page: Page, method: string, path: string, body?: object) {
  const answer = await page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        body,
      })
      return { ok: answer.ok, text: await answer.text() }
    },
    [method, path, body && JSON.stringify(body)] as const,
  )
  expect(answer.ok, answer.text).toBe(true)
  return JSON.parse(answer.text)
}

async function project(page: Page) {
  const me = await call(page, 'GET', '/me')
  const { id } = await call(page, 'POST', '/projects', {
    team_id: me.teams[0].id,
    name: 'Shop',
  })
  const { items } = await call(page, 'GET', `/environments?project_id=${id}`)
  const app = async (name: string, env: Record<string, string> = {}) => {
    const made = await call(page, 'POST', '/services', {
      environment_id: items[0].id,
      kind: 'app',
      name,
    })
    for (const [name, value] of Object.entries(env)) {
      await call(page, 'POST', `/services/${made.id}/env-vars`, {
        name,
        value,
      })
    }
    return made.id as string
  }
  const database = async (name: string) => {
    const made = await call(page, 'POST', '/services', {
      environment_id: items[0].id,
      kind: 'database',
      name,
      database: { engine: 'postgres' },
    })
    return made.id as string
  }
  return { id: id as string, app, database }
}

test('the map shows who uses whom and opens the right screen', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, app, database } = await project(page)
  const web = await app('Web', { API_URL: 'http://token:hunter2@api:3000' })
  await app('Api', {
    DATABASE_URL: 'postgres://postgres:hunter2@shop-db:5432/postgres',
  })
  const db = await database('Shop DB')
  await app('Old page')

  await page.goto(`${podnest.url}/projects/${id}`)
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('listitem')).toHaveCount(4)
  const ground = map.locator('xpath=..')
  await expect(ground.locator('> svg > path[marker-end]')).toHaveCount(2)
  // The names of env vars show for what somebody points at, or reaches with the keyboard.
  await expect(ground.getByText('DATABASE_URL')).toBeHidden()
  await map.getByRole('link', { name: 'Api' }).focus()
  await expect(ground.getByText('DATABASE_URL')).toBeVisible()
  await expect(ground.getByText('API_URL')).toBeVisible()
  const shown = map.getByRole('link', { name: 'Shop DB' })
  await expect(map.getByText(/^PostgreSQL \d+$/)).toBeVisible()

  const table = page.getByRole('table', { name: 'Services in production' })
  await expect(table.getByRole('row', { name: 'Web' })).toContainText('Api through API_URL')
  await expect(table.getByRole('row', { name: 'Api' }).last()).toContainText(
    'Shop DB through DATABASE_URL',
  )
  await expect(table.getByRole('link', { name: 'Shop DB' })).toHaveAttribute(
    'href',
    `/databases/${db}`,
  )
  expect(await page.content()).not.toContain('hunter2')

  // A panel opens over the map. The keyboard goes there, and back again.
  await shown.click()
  await expect(page.getByRole('region', { name: 'Shop DB' })).toContainText('Used byApi')
  await page.keyboard.press('Escape')
  await expect(page.getByRole('region', { name: 'Shop DB' })).toBeHidden()
  await expect(shown).toBeFocused()

  await map.getByRole('link', { name: 'Web' }).focus()
  await page.keyboard.press('Enter')
  const panel = page.getByRole('region', { name: 'Web' })
  await expect(panel.getByText('There are no deploys yet.')).toBeVisible()
  await panel.getByRole('button', { name: 'Env vars' }).click()
  await expect(panel.getByRole('row', { name: /API_URL/ })).toBeVisible()
  await page.reload()
  await panel.getByRole('link', { name: 'Open page' }).click()
  await expect(page).toHaveURL(`${podnest.url}/projects/${id}/apps/${web}`)
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
})

test('each environment has its own tab with its own map', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Web')
  await call(page, 'POST', '/environments', {
    project_id: id,
    name: 'staging',
  })
  await page.goto(`${podnest.url}/projects/${id}`)
  const tab = (name: string) =>
    page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name, exact: true })
  await expect(tab('production')).toHaveAttribute('aria-current', 'page')
  await tab('staging').click()
  await expect(page.getByText('Nothing runs here yet.')).toBeVisible()
  await expect(tab('staging')).toHaveAttribute('aria-current', 'page')
  await expect(tab('production')).not.toHaveAttribute('aria-current')
  await page.reload()
  await expect(tab('staging')).toHaveAttribute('aria-current', 'page')
  await tab('production').click()
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('link', { name: 'Web' })).toBeVisible()
})

test('the map stays usable with 100 apps, and a phone shows only the table', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Api')
  for (let i = 1; i < 100; i++) await app(`App ${i}`, i <= 30 ? { API: 'http://api' } : {})

  await page.goto(`${podnest.url}/projects/${id}`)
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('listitem')).toHaveCount(100)
  const wide = () =>
    page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
  expect(await wide()).toBe(false)
  const last = map.getByRole('link', { name: 'App 99', exact: true })
  await last.focus()
  await expect(last).toBeInViewport()
  await page.getByLabel('Find').fill('app 77')
  await expect(map.getByRole('listitem')).toHaveCount(1)

  await page.setViewportSize({ width: 390, height: 844 })
  await page.reload()
  await expect(page.getByRole('link', { name: /^App \d+$/ })).toHaveCount(99)
  await expect(map.getByRole('link')).toHaveCount(0)
  expect(await wide()).toBe(false)
})

test('a panel asks before typed text is lost', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Web')
  await app('Api')
  await page.goto(`${podnest.url}/projects/${id}`)
  const map = page.getByRole('list', { name: 'Map' })
  await map.getByRole('link', { name: 'Web' }).click()
  const panel = page.getByRole('region', { name: 'Web' })
  await panel.getByRole('button', { name: 'Settings' }).click()
  const name = panel.getByLabel('Name', { exact: true })
  await name.fill('Web 2')
  await page.keyboard.press('Escape')
  const question = page.getByRole('dialog', { name: 'Close without saving?' })
  await expect(question).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(question).toBeHidden()
  await expect(name).toHaveValue('Web 2')
  await page.keyboard.press('Escape')
  await question.getByRole('button', { name: 'Keep writing' }).click()
  // The X and the other tabs of the panel ask too.
  await panel.getByRole('button', { name: 'Close', exact: true }).click()
  await question.getByRole('button', { name: 'Keep writing' }).click()
  await panel.getByRole('button', { name: 'Env vars' }).click()
  const leave = page.getByRole('dialog', { name: 'Leave without saving?' })
  await leave.getByRole('button', { name: 'Keep writing' }).click()
  // So does another card. The panel can lie over it, so this one takes the keyboard.
  await map.getByRole('link', { name: 'Api' }).press('Enter')
  await leave.getByRole('button', { name: 'Keep writing' }).click()
  await expect(name).toHaveValue('Web 2')
  await panel.getByRole('button', { name: 'Close', exact: true }).click()
  await question.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(panel).toBeHidden()
})

test('the canvas moves and zooms, and every card can be put anywhere', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const { id, app, database } = await project(page)
  await app('Web', { API_URL: 'http://api:3000' })
  await app('Api', { DATABASE_URL: 'postgres://postgres:x@shop-db:5432/postgres' })
  await database('Shop DB')
  await app('Old page')
  await page.goto(`${podnest.url}/projects/${id}`)

  const map = page.getByRole('list', { name: 'Map of production' })
  const card = (name: string) => map.getByRole('listitem').filter({ hasText: name })
  const where = async (name: string) => (await card(name).boundingBox())!
  const ground = page.getByRole('region', { name: 'Canvas of production' })
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const panel = page.getByRole('region', { name: 'Api' })
  await expect(card('Old page')).toBeVisible()
  const drag = async (from: { x: number; y: number }, x: number, y: number) => {
    await page.mouse.move(from.x, from.y)
    await page.mouse.down()
    await page.mouse.move(from.x + x / 2, from.y + y / 2)
    await page.mouse.move(from.x + x, from.y + y)
    await page.mouse.up()
  }
  const middle = (box: { x: number; y: number; width: number; height: number }) => ({
    x: box.x + box.width / 2,
    y: box.y + box.height / 2,
  })
  const near = (a: { x: number; y: number }, x: number, y: number) => {
    expect(Math.abs(a.x - x), `x ${a.x}, not ${x}`).toBeLessThan(2)
    expect(Math.abs(a.y - y), `y ${a.y}, not ${y}`).toBeLessThan(2)
  }

  // The ground moves in every direction, with all cards on it.
  const room = (await ground.boundingBox())!
  const empty = { x: room.x + room.width / 2, y: room.y + room.height - 30 }
  const before = { api: await where('Api'), old: await where('Old page') }
  await drag(empty, 90, -60)
  near(await where('Api'), before.api.x + 90, before.api.y - 60)
  near(await where('Old page'), before.old.x + 90, before.old.y - 60)
  await drag(empty, -150, 30)
  near(await where('Api'), before.api.x - 60, before.api.y - 30)

  // Ctrl and the wheel zoom at the mouse.
  const start = await where('Api')
  const at = middle(start)
  await page.mouse.move(at.x, at.y)
  await page.keyboard.down('Control')
  await page.mouse.wheel(0, 50)
  await page.keyboard.up('Control')
  await expect.poll(async () => (await where('Api')).width).toBeLessThan(start.width * 0.8)
  const small = middle(await where('Api'))
  near(small, at.x, at.y)

  // A card moves alone, its lines follow, and the panel stays closed.
  const lines = map.locator('xpath=..').locator('svg > path[marker-end]')
  const paths = () => lines.evaluateAll((all) => all.map((one) => one.getAttribute('d')))
  const linesBefore = await paths()
  const web = await where('Web')
  const api = await where('Api')
  await drag(middle(api), 40, 150)
  near(await where('Api'), api.x + 40, api.y + 150)
  near(await where('Web'), web.x, web.y)
  expect(await paths()).not.toEqual(linesBefore)
  await expect(panel).toBeHidden()

  // A click still opens it, and so does the keyboard.
  await card('Api').click()
  await expect(panel).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(panel).toBeHidden()

  // Shift and the arrows do the same without a mouse.
  const link = map.getByRole('link', { name: 'Api' })
  await link.focus()
  const held = await where('Api')
  await page.keyboard.press('Shift+ArrowRight')
  expect((await where('Api')).x).toBeGreaterThan(held.x + 5)

  // The places are still there after a reload, and go back when asked.
  const apart = async () => {
    const [a, b] = [await where('Api'), await where('Web')]
    return [(a.x - b.x) / a.width, (a.y - b.y) / a.width].map((one) => one.toFixed(1))
  }
  const placed = await apart()
  await page.reload()
  await expect(card('Api')).toBeVisible()
  await expect.poll(apart).toEqual(placed)
  await button('Tidy up').click()
  await expect.poll(paths).toEqual(linesBefore)
  await button('Undo tidy up').click()
  await expect.poll(apart).toEqual(placed)

  // Fit brings everything into sight, wherever it went.
  await drag(empty, -2000, -2000)
  await button('Fit').click()
  for (const name of ['Web', 'Api', 'Shop DB', 'Old page']) {
    await expect(card(name)).toBeInViewport({ ratio: 0.99 })
  }
})

test('two fingers zoom the canvas and one finger moves a card', async ({
  browser,
  browserName,
  podnest,
}) => {
  test.skip(browserName !== 'chromium', 'only Chromium can play fingers')
  const context = await browser.newContext({
    hasTouch: true,
    viewport: { width: 1180, height: 820 },
  })
  const page = await context.newPage()
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Web')
  await page.goto(`${podnest.url}/projects/${id}`)
  const card = page.getByRole('list', { name: 'Map of production' }).getByRole('listitem')
  await expect(card).toBeVisible()
  const fingers = await context.newCDPSession(page)
  const touch = (type: string, ...points: [number, number][]) =>
    fingers.send('Input.dispatchTouchEvent', {
      type: type as 'touchStart',
      touchPoints: points.map(([x, y], id) => ({ x, y, id })),
    })
  const first = (await card.boundingBox())!
  const [x, y] = [first.x + 100, first.y + 60]
  await touch('touchStart', [x, y])
  await touch('touchMove', [x + 30, y + 40])
  await touch('touchMove', [x + 60, y + 80])
  await touch('touchEnd')
  const moved = (await card.boundingBox())!
  expect(Math.abs(moved.x - first.x - 60)).toBeLessThan(2)
  expect(Math.abs(moved.y - first.y - 80)).toBeLessThan(2)

  await touch('touchStart', [500, 500], [600, 500])
  await touch('touchMove', [470, 500], [630, 500])
  await touch('touchMove', [450, 500], [650, 500])
  await touch('touchEnd')
  const larger = (await card.boundingBox())!
  expect(larger.width).toBeGreaterThan(moved.width * 1.5)
  await context.close()
})
