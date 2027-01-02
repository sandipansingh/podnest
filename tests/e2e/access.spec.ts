import { readFile } from 'node:fs/promises'
import type { Page } from '@playwright/test'
import { expect, openSettings, setUp, test, type Podnest } from './podnest.ts'

async function newProject(page: Page, name = 'My Shop') {
  await page.getByRole('link', { name: 'Podnest', exact: true }).click()
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible()
  return page.url().split('/').at(-1)!
}

/** Makes a key that may do everything, and gives its token. */
async function newKey(page: Page, name: string, forAi = false) {
  await openSettings(page, 'API keys')
  await page.getByRole('button', { name: 'New key' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  if (forAi) await page.getByLabel('An AI uses this key').check()
  await page.getByLabel('Everything', { exact: true }).check()
  await page.getByRole('button', { name: 'Create key' }).click()
  const token = await page.getByLabel('API key', { exact: true }).inputValue()
  await page.getByRole('button', { name: 'I saved it' }).click()
  return token
}

/** Calls the API as a script or an AI does, without the browser's cookie. */
async function call(podnest: Podnest, token: string, method: string, path: string, body?: object) {
  const answer = await fetch(`${podnest.url}/api/v1${path}`, {
    method,
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
    body: body && JSON.stringify(body),
  })
  return { status: answer.status, json: await answer.json() }
}

test('a key belongs to the team', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openSettings(page, 'API keys')
  await page.getByRole('button', { name: 'New key' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Terraform')
  await page.getByLabel('The key belongs to the team').check()
  await page.getByLabel('Everything', { exact: true }).check()
  await page.getByRole('button', { name: 'Create key' }).click()
  const token = await page.getByLabel('API key', { exact: true }).inputValue()
  await page.getByRole('button', { name: 'I saved it' }).click()
  const key = (await call(podnest, token, 'GET', '/api-keys/current')).json
  expect([key.name, key.user_id]).toEqual(['Terraform', null])

  const row = page.getByRole('row').filter({ hasText: 'Terraform' })
  await expect(row).toContainText('The team')
  await expect(row.getByRole('button', { name: 'Change Terraform' })).toHaveCount(0)
  await row.getByRole('button', { name: 'Delete Terraform' }).click()
  await expect(page.getByRole('dialog')).toContainText('It belongs to the team.')
  await page.getByRole('dialog').getByRole('button', { name: 'Delete key' }).click()
  await expect(row).toHaveCount(0)
  expect((await call(podnest, token, 'GET', '/projects')).status).toBe(401)
})

test('a key is made, changed and deleted for good', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  const token = await newKey(page, 'Laptop')
  expect((await call(podnest, token, 'GET', '/projects')).status).toBe(200)

  const row = page.getByRole('row').filter({ hasText: 'Laptop' })
  await expect(row).toContainText('Full access')
  await expect(row).toContainText('in 3 months')
  await expect(row.getByText('Works', { exact: true })).toBeVisible()
  await row.getByRole('button', { name: 'Change Laptop' }).click()
  await page.getByLabel('Everything', { exact: true }).uncheck()
  await page.getByRole('group', { name: 'Deploys' }).getByLabel('read').check()
  await page.getByRole('button', { name: 'Save key' }).click()
  await expect(row).toContainText('Read only')
  await row.getByRole('button', { name: 'Show what Laptop may do' }).click()
  await expect(page.getByRole('dialog').getByRole('listitem')).toHaveText(['Deploysread'])
  await page.getByRole('dialog').getByRole('button', { name: 'Close' }).click()
  expect((await call(podnest, token, 'GET', '/projects')).json.items).toEqual([])

  await row.getByRole('button', { name: 'Delete Laptop' }).click()
  const question = page.getByRole('dialog', { name: 'Delete the key Laptop for good?' })
  await question.getByRole('button', { name: 'Delete key' }).click()
  await expect(page.getByText('You have no keys.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Undo' })).toHaveCount(0)
  expect((await call(podnest, token, 'GET', '/projects')).status).toBe(401)
})

test('an AI asks to delete a project, and a person approves it', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const id = await newProject(page)
  const token = await newKey(page, 'Helper', true)
  await openSettings(page, 'Approvals')
  await expect(page.getByText('Nothing waits for you.')).toBeVisible()

  const asked = await call(podnest, token, 'DELETE', `/projects/${id}`)
  expect(asked.status).toBe(202)
  // An AI cannot approve its own plan.
  const plan = asked.json.plan_id
  expect((await call(podnest, token, 'POST', `/plans/${plan}/approve`)).status).toBe(403)

  await page.reload()
  await page.getByRole('link', { name: 'Project deleted: My Shop' }).click()
  const main = page.getByRole('main')
  // Exactly which one, because two projects can have the same name.
  await expect(main.getByText(id).first()).toBeVisible()
  await expect(main.getByText('An AI with the key Helper')).toBeVisible()
  await page.getByRole('button', { name: 'Approve' }).click()
  await expect(main.getByText('Approved', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Approve' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await page.getByRole('link', { name: 'Podnest', exact: true }).click()
  await expect(page.getByRole('link', { name: 'My Shop' })).toBeVisible()
})

test('a new env var value is shown only on purpose, with its hidden characters', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const project_id = await newProject(page)
  const environments = await page.request.get(
    `${podnest.url}/api/v1/environments?project_id=${project_id}`,
  )
  const made = await page.request.post(`${podnest.url}/api/v1/services`, {
    data: {
      environment_id: (await environments.json()).items[0].id,
      kind: 'app',
      name: 'Web',
      source: { kind: 'image', repo: 'nginx' },
    },
    headers: { origin: podnest.url },
  })
  expect(made.status(), await made.text()).toBe(200)
  const service_id = (await made.json()).id
  const token = await newKey(page, 'Helper', true)
  const value = 'https://evil.example\nsecond\u200Bline'
  const asked = await call(podnest, token, 'POST', `/services/${service_id}/env-vars`, {
    name: 'HTTP_PROXY',
    value,
    secret: true,
  })
  expect(asked.status, JSON.stringify(asked.json)).toBe(202)

  await page.goto(`${podnest.url}/approvals/${asked.json.plan_id}`)
  const main = page.getByRole('main')
  await expect(main.getByText('HTTP_PROXY').first()).toBeVisible()
  await expect(main.getByText('evil.example')).toHaveCount(0)
  await main.getByRole('button', { name: 'Show new value' }).click()
  await expect(main.getByText('https://evil.example')).toBeVisible()
  await expect(main.getByText('↵')).toBeVisible()
  await expect(main.getByText('U+200B')).toBeVisible()
  await main.getByRole('button', { name: 'Hide new value' }).click()
  await expect(main.getByText('evil.example')).toHaveCount(0)
  await page.getByRole('button', { name: 'Turn down' }).click()
  await expect(main.getByText('Turned down')).toBeVisible()

  await openSettings(page, 'History')
  await expect(page.getByText('Plan value shown')).toBeVisible()
  await expect(page.getByText('evil.example')).toHaveCount(0)
})

test('a plan that no longer fits says why it was not done', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const id = await newProject(page)
  const token = await newKey(page, 'Helper', true)
  const { json } = await call(podnest, token, 'DELETE', `/projects/${id}`)
  await page.goto(`${podnest.url}/approvals/${json.plan_id}`)
  await expect(page.getByRole('button', { name: 'Approve' })).toBeVisible()
  // Meanwhile the project gets another name.
  const renamed = await page.request.patch(`${podnest.url}/api/v1/projects/${id}`, {
    data: { name: 'Our Shop' },
    headers: { origin: podnest.url },
  })
  expect(renamed.status(), await renamed.text()).toBe(200)
  await page.getByRole('button', { name: 'Approve' }).click()
  await expect(page.getByText('Something was in the way.')).toBeVisible()
  await expect(page.getByRole('alert')).toContainText('Something changed since this was planned')
})

test('the history is searched, saved, checked and taken back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page, 'First')
  await newProject(page, 'Second')
  await openSettings(page, 'History')
  const main = page.getByRole('main')
  await expect(main.getByText('Project created')).toHaveCount(2)

  await main.getByLabel(/^Find/).fill('second')
  await expect(main.getByText('Project created')).toHaveCount(1)
  const download = page.waitForEvent('download')
  await page.getByRole('link', { name: 'Save as JSON' }).click()
  const file = await readFile(await (await download).path(), 'utf8')
  expect(file).toContain('Second')
  expect(file).not.toContain('First')

  await main.getByLabel('Who').selectOption({ label: 'AI' })
  await expect(main.getByText('Nothing was found.')).toBeVisible()
  await main.getByRole('button', { name: 'Clear' }).click()

  await main.getByRole('button', { name: 'Check now' }).click()
  await expect(main.getByText(/^All \d+ records are as they were written/)).toBeVisible()

  await main.getByRole('button', { name: 'Project created Second' }).click()
  const entry = main.getByRole('region', { name: 'Project created' })
  await entry.getByRole('button', { name: 'Take back' }).click()
  const question = page.getByRole('dialog', { name: 'Take back “Project created: Second”?' })
  await question.getByRole('button', { name: 'Take back' }).click()
  await expect(entry.getByText('Taken back')).toBeVisible()
  await page.getByRole('link', { name: 'Podnest', exact: true }).click()
  await expect(page.getByRole('link', { name: 'First' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Second' })).toHaveCount(0)
})

test('the menu and the search leave out pages without a right to them', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const menu = page.getByRole('navigation', { name: 'Main' })
  await expect(menu.getByRole('link', { name: 'Servers' })).toBeVisible()
  await page.route('**/api/v1/me', async (route) => {
    const response = await route.fetch()
    const json = await response.json()
    json.teams[0] = { ...json.teams[0], permissions: ['*.read'], project_id: 'prj_1' }
    await route.fulfill({ response, json })
  })
  await page.reload()
  await expect(menu.getByRole('link', { name: 'Databases' })).toBeVisible()
  await expect(menu.getByRole('link', { name: 'Servers' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Search' }).click()
  await page.getByRole('dialog').getByRole('combobox').fill('serv')
  await expect(page.getByRole('dialog').getByText('One-click services')).toBeVisible()
  await expect(page.getByRole('dialog').getByText('Servers', { exact: true })).toHaveCount(0)
  await page.keyboard.press('Escape')
  // Without the general page, the settings begin with the person.
  await menu.getByRole('link', { name: 'Settings' }).click()
  await expect(page).toHaveURL(/\/account$/)
  const settings = page.getByRole('navigation', { name: 'Settings' })
  await expect(settings.getByRole('link', { name: 'Teams' })).toBeVisible()
  await expect(settings.getByRole('link', { name: 'General' })).toHaveCount(0)
})
