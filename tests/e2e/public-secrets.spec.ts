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

test('a person lets Podnest search the pages of an app for secrets, and sees what it found', async ({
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
  // Here is no engine that searches, so the test says what was found.
  let search: object | null = null
  await page.route(`**/api/v1/services/${app.id}/public-secrets`, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const answer = await route.fetch()
    return route.fulfill({ response: answer, json: { ...(await answer.json()), search } })
  })
  const saved = async () => (await call(page, 'GET', `/services/${app.id}/public-secrets`)).on
  const origin = new URL(page.url()).origin
  await page.goto(`${origin}/projects/${project.id}/apps/${app.id}/public-secrets`)

  await page.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByText('It was not searched yet.')).toBeVisible()
  expect(await saved()).toBe(true)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('button', { name: 'Switch on' })).toBeVisible()
  expect(await saved()).toBe(false)

  await call(page, 'PUT', `/services/${app.id}/public-secrets`, { on: true })
  const clean = { deploy_id: 'dep_1', at: Date.now() - 60_000, failed: false, files: 4, left_out: 1, env_vars_left_out: 0 }
  search = { ...clean, found: false, leaks: [] }
  await page.reload()
  await expect(page.getByText('Nothing found', { exact: true })).toBeVisible()
  await expect(page.getByText('1 more could not be read')).toBeVisible()
  const leaks = [{ env_var: 'VITE_PAY_KEY', path: '/assets/app.js' }]
  search = { ...clean, found: true, leaks }
  await page.reload()
  await expect(page.getByText('Secret found', { exact: true })).toBeVisible()
  await expect(page.getByRole('listitem').filter({ hasText: '/assets/app.js' })).toContainText(
    'VITE_PAY_KEY',
  )
  await expect(page.getByText('mark it as not secret')).toBeVisible()
  // Somebody who may not see env vars.
  search = { ...clean, found: true, leaks: null }
  await page.reload()
  await expect(page.getByText('Ask somebody who may see its env vars.')).toBeVisible()
})
