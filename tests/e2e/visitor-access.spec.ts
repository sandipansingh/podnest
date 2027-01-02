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

test('a person closes a whole project and opens one environment again', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const { items } = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const [environment] = items
  const app = await call(page, 'POST', '/services', {
    environment_id: environment.id,
    kind: 'app',
    name: 'my-shop',
  })
  const { origin } = new URL(page.url())
  const settings = `${origin}/projects/${project.id}/settings`
  const rules = `${origin}/projects/${project.id}/apps/${app.id}/rules`

  await page.goto(settings)
  const list = page.getByRole('list', { name: 'Who may visit' })
  await expect(list.getByText('Everyone, unless an app says otherwise')).toHaveCount(
    1 + items.length,
  )
  await page.getByRole('button', { name: 'Change who may visit The whole project' }).click()
  const window = page.getByRole('dialog')
  await window.getByLabel('Who gets in').selectOption('password')
  await window.getByLabel('Name', { exact: true }).fill('guest')
  await window.getByLabel('Password', { exact: true }).fill('short')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(window.getByText('The password needs at least 8 characters.')).toBeVisible()
  await window.getByLabel('Password', { exact: true }).fill('correct horse')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(list.getByText('People with the password of guest', { exact: true })).toBeVisible()
  await expect(list.getByText('As the project: people with the password of guest')).toHaveCount(
    items.length,
  )

  await page.goto(rules)
  const note = page.getByRole('note')
  await expect(note).toContainText('The project of this app asks all visitors for the password of')
  await expect(page.getByText('This app has no password of its own.')).toBeVisible()

  await page.goto(settings)
  await page.getByRole('button', { name: `Change who may visit ${environment.name}` }).click()
  await window.getByLabel('Who gets in').selectOption('sign_in')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(list.getByText('People who sign in to Podnest')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(list.getByText('As the project: people with the password of guest')).toHaveCount(
    items.length,
  )

  await page.getByRole('button', { name: `Change who may visit ${environment.name}` }).click()
  await window.getByLabel('Who gets in').selectOption('open')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(window).toBeHidden()
  await page.goto(rules)
  await expect(page.getByText('Everyone can open this app without a password.')).toBeVisible()
  await expect(note).toBeHidden()
})
