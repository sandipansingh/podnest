import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const call = (page: Page, method: string, path: string, body?: object) =>
  page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        ...(body && { body: JSON.stringify(body) }),
      })
      if (!answer.ok) throw new Error(`${method} ${path}: ${await answer.text()}`)
      return answer.json()
    },
    [method, path, body] as const,
  )

test('a person lets Podnest open the most visited pages first, and names one to leave out', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const app = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
  })
  // Here are no visitors, so the test says what they opened.
  await page.route(`**/api/v1/services/${app.id}/visited-pages`, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const answer = await route.fetch()
    const pages = [{ path: '/prices', views: 41 }]
    return route.fulfill({ response: answer, json: { ...(await answer.json()), pages } })
  })
  const saved = async () => {
    const { on, skip } = await call(page, 'GET', `/services/${app.id}/visited-pages`)
    return { on, skip }
  }
  const origin = new URL(page.url()).origin
  await page.goto(`${origin}/projects/${project.id}/apps/${app.id}/page-check`)
  await expect(page.getByText('41 views')).toBeVisible()

  // What is typed is not lost when somebody switches it on.
  const names = page.getByRole('textbox', { name: 'Never open these pages' })
  await names.fill('/account\n\n /cart ')
  await page.getByRole('button', { name: 'Switch on' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('uses the same data as the live one')
  await expect(question).toContainText('The request log of this app is off')
  expect(await saved()).toEqual({ on: false, skip: [] })
  await question.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByText('Does nothing', { exact: true })).toBeVisible()
  expect(await saved()).toEqual({ on: true, skip: ['/account', '/cart'] })

  await call(page, 'PUT', `/services/${app.id}/request-logs`, { on: true })
  await page.reload()
  await expect(page.getByText('On', { exact: true })).toBeVisible()
  await expect(names).toHaveValue('/account\n/cart')
  await names.fill('account')
  await page.getByRole('button', { name: 'Save pages' }).click()
  await expect(page.getByText('Each page has to start with /')).toBeVisible()
  await names.fill('/account')
  await page.getByRole('button', { name: 'Save pages' }).click()
  await expect(page.getByText('The page check of my-shop was changed.')).toBeVisible()
  expect(await saved()).toEqual({ on: true, skip: ['/account'] })
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(names).toHaveValue('/account\n/cart')
  await page.getByRole('button', { name: 'Switch off' }).click()
  await expect(page.getByRole('button', { name: 'Switch on' })).toBeVisible()
  expect(await saved()).toEqual({ on: false, skip: ['/account', '/cart'] })
})
