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

test('an env var comes from a secret store, and goes back to a typed value', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const team_id = (await call(page, 'GET', '/me')).teams[0].id
  const project = await call(page, 'POST', '/projects', {
    team_id,
    name: 'Shop',
  })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const app = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'Web',
    source: {
      kind: 'git',
      repo: 'https://example.com/shop.git',
      branch: 'main',
    },
  })
  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/env-vars`)

  // Without a store, the form says where to connect one.
  const form = page.getByRole('dialog')
  await page.getByRole('button', { name: 'Add env vars' }).click()
  await form.getByLabel('In a secret store').check()
  await expect(form.getByText('This team has no secret store yet.')).toBeVisible()
  await expect(form.getByRole('link', { name: 'Connect one' })).toHaveAttribute(
    'href',
    '/connections',
  )
  await expect(form.getByRole('button', { name: 'Add', exact: true })).toBeDisabled()

  await call(page, 'POST', '/connections', {
    team_id,
    kind: 'secrets',
    provider: 'vault',
    name: 'Safe',
    settings: { url: 'https://vault.example.com', token: 'not-a-real-token' },
  })
  await page.reload()
  await page.getByRole('button', { name: 'Add env vars' }).click()
  await form.getByLabel('In a secret store').check()
  await expect(form.getByLabel('Secret', { exact: true })).toBeHidden()
  await expect(form.getByText('Paths look like shop/production#DATABASE_URL.')).toBeVisible()
  await form.getByLabel('Name').fill('KEY')
  await form.getByLabel('Path').fill('shop/live#KEY')
  await form.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(page.getByRole('row', { name: /KEY.*From Safe: shop\/live#KEY/ })).toBeVisible()

  await page.getByRole('button', { name: 'Change KEY' }).click()
  await expect(form.getByLabel('Path')).toHaveValue('shop/live#KEY')
  await form.getByLabel('Path').fill('shop/live#OTHER')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('row', { name: /KEY.*From Safe: shop\/live#OTHER/ })).toBeVisible()

  await page.getByRole('button', { name: 'Change KEY' }).click()
  await form.getByLabel('In Podnest').check()
  await form.getByLabel('New value').fill('typed')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('row', { name: /KEY.*Saved, hidden/ })).toBeVisible()
})

test('whoever may not see the connections gets no choice of a store', async ({ page, podnest }) => {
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
    name: 'Web',
    source: {
      kind: 'git',
      repo: 'https://example.com/shop.git',
      branch: 'main',
    },
  })
  const permissions = ['projects.*', 'environments.*', 'services.*', 'env_vars.*']
  const teams = [{ ...me.teams[0], permissions }]
  await page.route(/\/api\/v1\/me$/, (route) => route.fulfill({ json: { ...me, teams } }))
  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/env-vars`)
  await page.getByRole('button', { name: 'Add env vars' }).click()
  await expect(page.getByRole('textbox', { name: 'Env vars' })).toBeVisible()
  await expect(page.getByLabel('In a secret store')).toBeHidden()
})
