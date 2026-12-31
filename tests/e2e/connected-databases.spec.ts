import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** Calls the real API as the person who is signed in. */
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

/** An app in a new project, and a function that puts a database beside it. */
async function shop(page: Page) {
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  const app = await call(page, 'POST', '/services', {
    environment_id,
    kind: 'app',
    name: 'Web',
    source: { kind: 'git', repo: 'https://example.com/shop.git', branch: 'main' },
  })
  const database = (name: string, engine: string) =>
    call(page, 'POST', '/services', {
      environment_id,
      kind: 'database',
      name,
      database: { engine },
    })
  return { me, vars: `/projects/${project.id}/apps/${app.id}/env-vars`, database }
}

test('an app gets a database in one step, and loses it again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { vars, database } = await shop(page)
  await database('Notes', 'sqlite')
  await page.goto(podnest.url + vars)
  const form = page.getByRole('dialog')

  // A file has no address, so there is nothing to choose yet.
  await page.getByRole('button', { name: 'Connect a database' }).click()
  await expect(form.getByRole('link', { name: 'Create a database' })).toBeVisible()
  await form.getByText('Close', { exact: true }).click()

  await database('Cache', 'redis')
  const { id, password } = await database('Shop DB', 'postgres')
  await page.reload()
  await page.getByRole('button', { name: 'Connect a database' }).click()
  await expect(form.getByLabel('Name for: Whole address')).toHaveValue('REDIS_URL')
  await form.getByLabel('Database', { exact: true }).selectOption({ label: 'Shop DB (PostgreSQL)' })
  await expect(form.getByLabel('Name for: Whole address')).toHaveValue('DATABASE_URL')
  await form.getByLabel('Whole address', { exact: true }).uncheck()
  await form.getByRole('button', { name: 'Connect' }).click()
  await expect(form.getByText('Tick at least one.')).toBeVisible()
  await form.getByLabel('Whole address', { exact: true }).check()
  await form.getByLabel('Password', { exact: true }).check()
  await form.getByLabel('Name for: Password').fill('PGPASSWORD')
  await form.getByRole('button', { name: 'Connect' }).click()
  await expect(
    page.getByRole('row', { name: /DATABASE_URL.*From Shop DB: whole address.*Only the app/ }),
  ).toBeVisible()
  await expect(page.getByRole('row', { name: /PGPASSWORD.*From Shop DB: password/ })).toBeVisible()
  await expect(page.getByText(password)).toHaveCount(0)

  // One of them gets a value of its own.
  await page.getByRole('button', { name: 'Change PGPASSWORD' }).click()
  await expect(form.getByText('Its value comes from a database.')).toBeVisible()
  await form.getByRole('button', { name: 'Use another value' }).click()
  await form.getByLabel('New value').fill('typed')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('row', { name: /PGPASSWORD.*Saved, hidden/ })).toBeVisible()

  await page.goto(`${podnest.url}/databases/${id}`)
  await expect(page.getByRole('row', { name: /Web.*DATABASE_URL/ })).toBeVisible()
  await page.getByRole('button', { name: 'Connect an app' }).click()
  await expect(form.getByText('There is no other app in the same environment')).toBeVisible()
  await form.getByText('Close', { exact: true }).click()
  await page.getByRole('button', { name: 'Disconnect Web' }).click()
  await expect(form).toContainText('Disconnect Web from Shop DB?')
  await form.getByRole('button', { name: 'Disconnect' }).click()
  await expect(page.getByText('No app is connected yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('row', { name: /Web.*DATABASE_URL/ })).toBeVisible()
})

test('whoever may not change the database cannot connect it', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { me, vars, database } = await shop(page)
  const { id } = await database('Shop DB', 'postgres')
  const permissions = ['projects.*', 'environments.*', 'services.*', 'env_vars.*', 'databases.read']
  const teams = [{ ...me.teams[0], permissions }]
  await page.route(/\/api\/v1\/me$/, (route) => route.fulfill({ json: { ...me, teams } }))
  await page.goto(podnest.url + vars)
  await expect(page.getByRole('button', { name: 'Add env vars' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Connect a database' })).toHaveCount(0)
  await page.goto(`${podnest.url}/databases/${id}`)
  await expect(page.getByText('No app is connected yet.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Connect an app' })).toHaveCount(0)
})
