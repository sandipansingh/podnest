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

test('a person lets Podnest restart an app that hangs, and takes it back', async ({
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
  // Here is no engine that restarts it, so the test says what happened.
  let seen: object = {}
  await page.route(`**/api/v1/services/${app.id}/self-heal`, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const answer = await route.fetch()
    return route.fulfill({ response: answer, json: { ...(await answer.json()), ...seen } })
  })
  const saved = async () => (await call(page, 'GET', `/services/${app.id}/self-heal`)).on
  const origin = new URL(page.url()).origin
  await page.goto(`${origin}/projects/${project.id}/apps/${app.id}/self-repair`)

  await page.getByRole('button', { name: 'Switch on' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('too busy to answer')
  expect(await saved()).toBe(false)
  await question.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByText('None. The app did not need one.')).toBeVisible()
  expect(await saved()).toBe(true)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('button', { name: 'Switch on' })).toBeVisible()
  expect(await saved()).toBe(false)

  await call(page, 'PUT', `/services/${app.id}/self-heal`, { on: true })
  seen = { gave_up: true, restarts: [Date.now() - 60_000, Date.now() - 300_000] }
  await page.reload()
  await expect(page.getByText('Gave up', { exact: true })).toBeVisible()
  await expect(page.getByText('restarted this app as often as it may')).toBeVisible()
  // Nothing to ask about when it is switched off.
  await page.getByRole('button', { name: 'Switch off' }).click()
  await expect(page.getByText('Self-repair of my-shop was switched off.')).toBeVisible()
  expect(await saved()).toBe(false)
})
