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

test('a person closes a site, opens it again, and gives it own pages', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const team_id = me.teams[0].id
  const project = await call(page, 'POST', '/projects', {
    team_id,
    name: 'Shop',
  })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const app = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
  })
  const rules = () => call(page, 'GET', `/services/${app.id}/site-rules`)
  await page.goto(`${new URL(page.url()).origin}/projects/${project.id}/apps/${app.id}/rules`)

  await page.getByRole('button', { name: 'Set a password' }).click()
  await page.getByLabel('Name', { exact: true }).fill('guest')
  await page.getByRole('textbox', { name: 'Password' }).fill('short')
  await page.getByRole('button', { name: 'Save password' }).click()
  await expect(page.getByText('The password needs at least 8 characters.')).toBeVisible()
  await page.getByRole('textbox', { name: 'Password' }).fill('correct horse')
  await page.getByRole('button', { name: 'Save password' }).click()
  await expect(page.getByText('Visitors need the password of guest.')).toBeVisible()

  await page.getByRole('button', { name: 'Remove password' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Remove password' }).click()
  await expect(page.getByText('Everyone can open this app without a password.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Visitors need the password of guest.')).toBeVisible()

  await page.getByRole('button', { name: 'Start maintenance' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Start maintenance' }).click()
  await expect(page.getByText('Maintenance is on.')).toBeVisible()
  await page.getByRole('button', { name: 'End maintenance' }).click()
  await expect(page.getByRole('button', { name: 'Start maintenance' })).toBeVisible()

  await page.getByLabel('Keep out').fill('nonsense')
  await page.getByRole('button', { name: 'Save addresses' }).click()
  await expect(page.getByText('"nonsense" is not an IP address.')).toBeVisible()
  await page.getByLabel('Keep out').fill('10.1.2.3/8')
  await page.getByRole('button', { name: 'Save addresses' }).click()
  await expect(page.getByLabel('Keep out')).toHaveValue('10.0.0.0/8')

  await page.getByLabel('One header per line').fill('X-Frame-Options: DENY')
  await page.getByRole('button', { name: 'Save headers' }).click()
  await expect.poll(async () => (await rules()).headers).toEqual({ 'X-Frame-Options': 'DENY' })

  await page.getByLabel('Page', { exact: true }).selectOption('404')
  await page.getByLabel('HTML').fill('<h1>Gone</h1>')
  await page.getByRole('button', { name: 'Save page' }).click()
  await expect.poll(async () => (await rules()).pages).toEqual({ '404': '<h1>Gone</h1>' })
})
