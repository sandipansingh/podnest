import type { Page } from '@playwright/test'
import { expect, openSettings, setUp, test } from './podnest.ts'

/** An app made through the real API. */
async function makeApp(page: Page, url: string) {
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${url}/api/v1${path}`, {
      data,
      headers: { Origin: url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(`${url}/api/v1${path}`)).json()
  const me = await get('/me')
  const project = await post('/projects', { team_id: me.teams[0].id, name: 'Internal' })
  const environments = await get(`/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  await post('/services', { environment_id, kind: 'app', name: 'codename-web' })
}

test('a team makes a status page, and visitors see only what it chose', async ({
  page,
  browser,
  podnest,
}) => {
  await setUp(page, podnest)
  await makeApp(page, podnest.url)
  await openSettings(page, 'Status pages')
  await page.getByRole('button', { name: 'New status page' }).click()
  await page.getByLabel('Name').fill('My Shop')
  await page.getByRole('button', { name: 'Create status page' }).click()
  await expect(page.getByRole('heading', { name: 'My Shop' })).toBeVisible()
  await expect(page.getByText('Podnest does not check your apps right now')).toBeVisible()
  await expect(page.getByRole('link', { name: 'Switch on site checks' })).toHaveAttribute(
    'href',
    '/servers/alerts',
  )
  const address = await page.getByText(/\/status\/my-shop-/).innerText()
  expect(address).toMatch(/\/status\/my-shop-[a-z0-9]{8}$/)

  // Somebody without an account, before and after the page is public.
  const visitor = await (await browser.newContext()).newPage()
  await visitor.goto(address)
  await expect(visitor.getByRole('heading', { name: 'There is no status page here' })).toBeVisible()

  await page.getByRole('button', { name: 'Add an app' }).click()
  await page.getByLabel('Name for visitors').fill('Website')
  await page.getByRole('button', { name: 'Add app' }).click()
  await expect(page.getByText('Internal / codename-web')).toBeVisible()

  await page.getByRole('button', { name: 'Write a note' }).click()
  await page.getByLabel('Title').fill('Paying is slow')
  await page.getByLabel('Text', { exact: true }).fill('<b>We</b> are on it')
  await page.getByRole('button', { name: 'Save note' }).click()
  await expect(page.getByText('Paying is slow')).toBeVisible()

  await page.getByRole('button', { name: 'Make it public' }).click()
  const question = page.getByRole('dialog')
  await expect(question.getByText('Website')).toBeVisible()
  await question.getByRole('button', { name: 'Make it public' }).click()
  await expect(page.getByText('Everyone who has the address can see this page.')).toBeVisible()

  // The badge is a real picture, and somebody without an account gets it too.
  const badge = page.getByRole('img', { name: 'The badge of this page' })
  await expect
    .poll(() => badge.evaluate((picture: HTMLImageElement) => picture.naturalWidth))
    .toBeGreaterThan(50)
  const picture = address.replace('/status/', '/api/v1/status/') + '/badge.svg'
  await expect(page.getByText(`[![Status](${picture})](${address})`)).toBeVisible()
  const drawn = await visitor.request.get(picture)
  expect(drawn.headers()['content-type']).toBe('image/svg+xml')
  expect(await drawn.text()).toContain('status: problem')

  await visitor.reload()
  await expect(visitor.getByRole('heading', { name: 'My Shop' })).toBeVisible()
  await expect(visitor.getByRole('status')).toHaveText('We are looking into a problem')
  await expect(visitor.getByRole('heading', { name: 'Website' })).toBeVisible()
  await expect(visitor.getByText('Not measured', { exact: true }).first()).toBeVisible()
  await expect(visitor.getByText('<b>We</b> are on it')).toBeVisible()
  await expect(visitor.getByText('codename')).toHaveCount(0)

  await page.getByRole('button', { name: 'Solved' }).click()
  await expect(page.getByText('Solved', { exact: true })).toBeVisible()
  await visitor.reload()
  await expect(visitor.getByRole('status')).toHaveText('Not measured right now')

  await page.getByRole('button', { name: 'Switch off' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch off' }).click()
  await expect(page.getByText('Nobody can see this page yet.')).toBeVisible()
  await expect(badge).toHaveCount(0)
  expect((await visitor.request.get(picture)).status()).toBe(404)
  await visitor.reload()
  await expect(visitor.getByRole('heading', { name: 'There is no status page here' })).toBeVisible()

  await page.getByRole('button', { name: 'Delete status page' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete status page' }).click()
  await expect(page.getByText('There is no status page yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('link', { name: 'My Shop' })).toBeVisible()
})

test('visitors read the days of each app, on a phone too', async ({ page, podnest }) => {
  const DAY = 24 * 60 * 60_000
  const now = Date.now()
  const today = Math.floor(now / DAY) * DAY
  // Plays the part of `engine`, which would have measured these.
  const days = (bad: Record<number, { checks: number; failed: number }>) =>
    Array.from({ length: 30 }, (_, at) => ({
      at: today - (29 - at) * DAY,
      ...(bad[at] ?? { checks: 1440, failed: 0 }),
    }))
  const long = 'Customer accounts and everything that belongs to them'
  await page.route('**/api/v1/status/shop', (route) =>
    route.fulfill({
      json: {
        name: 'Shop',
        about: '',
        state: 'partly_down',
        at: now,
        apps: [
          { name: 'Website', state: 'up', uptime: 100, days: days({}) },
          {
            name: long,
            state: 'down',
            uptime: 97.5,
            days: days({ 28: { checks: 1440, failed: 120 }, 3: { checks: 0, failed: 0 } }),
          },
        ],
        notes: [],
      },
    }),
  )
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await page.goto(`${podnest.url}/status/shop`)
    await expect(page.getByRole('status')).toHaveText(`Down: ${long}`)
    const tile = page.getByRole('listitem').filter({ hasText: long })
    await expect(tile.getByText('Down for about 2 hours')).toHaveCount(1)
    await expect(tile.getByText('Not measured')).toHaveCount(1)
    await expect(page.getByText('No problems on any day.')).toHaveCount(1)
    const wide = await page.evaluate(() => document.documentElement.scrollWidth)
    expect(wide).toBeLessThanOrEqual(width)
  }
  // Pointing at a bar tells about its day.
  const bars = page.getByRole('listitem').filter({ hasText: long }).locator('.touch-pan-y')
  const box = (await bars.boundingBox())!
  await page.mouse.move(box.x + (box.width * 28.5) / 30, box.y + 10)
  const line = page.getByRole('listitem').filter({ hasText: long }).locator('p').first()
  await expect(line).toContainText('Down for about 2 hours')
  await page.mouse.move(0, 0)
  await expect(line).toContainText('30 days ago')
  // So do the arrow keys. Today is red, because it is down now.
  const slider = page.getByRole('slider', { name: long })
  await slider.focus()
  await expect(line).toContainText('Down now')
  await slider.press('ArrowLeft')
  await expect(line).toContainText('Down for about 2 hours')
})
