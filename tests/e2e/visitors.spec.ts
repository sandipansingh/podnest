import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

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
  const project = await post('/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await get(`/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  const app = await post('/services', { environment_id, kind: 'app', name: 'Web' })
  return { id: app.id, path: `/projects/${project.id}/apps/${app.id}/visitors` }
}

test('the request log is off until somebody switches it on, and undo works', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  await page.goto(podnest.url + app.path)
  await expect(page.getByText('Request log is off')).toBeVisible()
  await expect(page.getByText('Nothing was counted, because the log is off.')).toBeVisible()
  await page.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByText('Request log is on')).toBeVisible()
  await expect(page.getByText('No requests yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Request log is off')).toBeVisible()
})

test('a team leaves its own visits out of the numbers', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  await page.goto(podnest.url + app.path)
  await expect(page.getByText('Request log is off')).toBeVisible()
  await expect(page.getByText('Leave out of the visitor numbers')).toHaveCount(0)
  await page.getByRole('button', { name: 'Switch on' }).click()
  await page.getByText('Leave out of the visitor numbers').click()
  await page.getByLabel('Paths').fill('/admin/*\n/health')
  await page.getByLabel('IP addresses').fill('203.0.113')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('203.0.113 is no IP address')).toBeVisible()
  await page.getByLabel('IP addresses').fill('203.0.113.7')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('What is left out was changed.')).toBeVisible()
  await page.reload()
  await page.getByText('Leave out of the visitor numbers').click()
  await expect(page.getByLabel('Paths')).toHaveValue('/admin/*\n/health')
  await expect(page.getByLabel('IP addresses')).toHaveValue('203.0.113.7')
})

test('visitors and requests are shown', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  // Plays the part of `engine`, which would have saved these.
  const day = { at: Date.UTC(2026, 11, 31), visitors: 2, views: 5, requests: 1234, errors: 1 }
  await page.route(`**/services/${app.id}/visitors**`, (route) =>
    route.fulfill({
      json: {
        days: [day],
        pages: [
          { name: '/pricing', views: 4 },
          { name: '*', views: 1 },
        ],
        referrers: [{ name: 'search.test', views: 3 }],
        browsers: [{ name: 'Firefox', views: 5 }],
        countries: [{ name: 'IN', views: 5 }],
      },
    }),
  )
  const asked: string[] = []
  await page.route(`**/services/${app.id}/requests**`, (route) => {
    const query = new URL(route.request().url()).searchParams
    asked.push(query.toString())
    const item = (id: string, path: string, status: number) => ({
      id,
      path,
      status,
      method: 'GET',
      at: day.at,
      duration_ms: 12,
      bytes: 5,
    })
    if (query.get('status') === '5') {
      return route.fulfill({ json: { items: [item('req_1', '/pay', 502)], next: null } })
    }
    const page = query.has('after')
      ? { items: [item('req_2', '/old', 200)], next: null }
      : { items: [item('req_3', '/pricing', 200)], next: 'req_3' }
    return route.fulfill({ json: page })
  })
  await page.goto(podnest.url + app.path)
  await expect(page.getByText('1,234').first()).toBeVisible()
  await expect(page.getByText('India')).toBeVisible()
  await expect(page.getByText('All others')).toBeVisible()
  await expect(page.getByText('search.test')).toBeVisible()
  await page.getByText('Each day').click()
  await expect(page.getByRole('rowheader', { name: 'Dec 31' })).toBeVisible()

  await expect(page.getByText('GET /pricing')).toBeVisible()
  await page.getByRole('button', { name: 'Show more' }).click()
  await expect(page.getByText('GET /old')).toBeVisible()
  await page.getByLabel('Answer').selectOption('5')
  await expect(page.getByText('GET /pay')).toBeVisible()
  await expect(page.getByText('GET /old')).toHaveCount(0)
  expect(asked.some((query) => query.includes('status=5'))).toBe(true)

  const last = () => new URLSearchParams(asked.at(-1))
  await page.getByLabel('When').selectOption('Last hour')
  await expect.poll(() => Date.now() - Number(last().get('from'))).toBeLessThan(61 * 60_000)
  expect(last().has('to')).toBe(false)
  await page.getByLabel('When').selectOption('Choose a time')
  await page.getByRole('button', { name: 'To: Any day' }).click()
  await page.getByRole('button', { name: 'Today' }).click()
  await page.getByLabel('To, time').fill('10:30')
  const end = new Date().setHours(10, 30, 59, 999)
  await expect.poll(() => Number(last().get('to'))).toBe(end)
  expect(last().has('from')).toBe(false)
})
