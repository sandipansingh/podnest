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

test('a person lets an app sleep, sees that it does, and takes it back', async ({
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
  // Here is no engine that lets it sleep and no address, so the test says how it is.
  let asleep = false
  let cannot: string | null = null
  await page.route(`**/api/v1/services/${app.id}/sleep`, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const answer = await route.fetch()
    return route.fulfill({ response: answer, json: { ...(await answer.json()), asleep, cannot } })
  })
  const saved = async () =>
    (await call(page, 'GET', `/services/${app.id}/sleep`)).after_minutes as number | null
  await page.goto(`${new URL(page.url()).origin}/projects/${project.id}/apps/${app.id}/sleep`)

  const choice = page.getByRole('combobox', { name: 'Sleep after' })
  const save = page.getByRole('button', { name: 'Save' })
  await expect(choice).toHaveValue('')
  await expect(save).toBeDisabled()
  await choice.selectOption('30 minutes without visitors')
  await save.click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('no work in the background')
  await question.getByRole('button', { name: 'Let it sleep' }).click()
  await expect(page.getByText('Sleeps when quiet')).toBeVisible()
  expect(await saved()).toBe(30)

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(choice).toHaveValue('')
  expect(await saved()).toBeNull()

  // One that an AI tool or the API chose is shown too.
  await call(page, 'PUT', `/services/${app.id}/sleep`, { after_minutes: 45 })
  asleep = true
  await page.reload()
  await expect(choice).toHaveValue('45')
  await expect(page.getByText('Asleep', { exact: true })).toBeVisible()
  // Nothing to ask about when it stays awake.
  await choice.selectOption('Never')
  await save.click()
  await expect(page.getByText('my-shop stays awake now.')).toBeVisible()
  expect(await saved()).toBeNull()

  cannot = 'It has scheduled jobs.'
  await page.reload()
  await expect(page.getByText('This app cannot sleep. It has scheduled jobs.')).toBeVisible()
  await expect(choice).toHaveCount(0)
})
