import type { Page } from '@playwright/test'
import { expect, type Podnest, setUp, test } from './podnest.ts'

async function start(page: Page, podnest: Podnest) {
  await setUp(page, podnest)
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const answer = await page.request.post(`${podnest.url}/api/v1/projects`, {
    data: { team_id: me.teams[0].id, name: 'Shop' },
  })
  expect(answer.ok(), await answer.text()).toBe(true)
  await page.goto(`${podnest.url}/databases`)
}

/** The tabs of a database. The menu also has a link to settings. */
const parts = (page: Page) => page.getByRole('navigation', { name: 'Parts' })

async function create(page: Page, kind = 'PostgreSQL') {
  await page.getByRole('link', { name: 'New database' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop DB')
  await page.getByRole('radio', { name: kind }).check({ force: true })
  if (kind === 'PostgreSQL') await page.getByLabel('Version').selectOption('17')
  await page.getByRole('button', { name: 'Create database' }).click()
}

test('a database is made, changed, stopped, deleted and restored', async ({ page, podnest }) => {
  await start(page, podnest)
  await expect(page.getByText('There are no databases yet.')).toBeVisible()
  await create(page)

  // The random password is shown here and never again.
  const password = page.getByText(/^[0-9a-f]{48}$/)
  await expect(password).toBeVisible()
  const secret = (await password.textContent()) ?? ''
  await expect(page.getByText(`postgres://app:${secret}@shop-db:5432/app`)).toBeVisible()
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
  await page.getByRole('button', { name: 'Copy Password' }).click()
  await expect(page.getByRole('status').filter({ hasText: 'Copied' })).toBeAttached()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(secret)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await expect(page.getByRole('heading', { name: 'Shop DB' })).toBeVisible()
  await expect(page.getByText('postgres://app:PASSWORD@shop-db:5432/app')).toBeVisible()
  await expect(page.getByText(secret)).toHaveCount(0)
  await expect(page.getByText(`podnest login ${podnest.url}`)).toBeVisible()
  await expect(page.getByText('podnest dev', { exact: true })).toBeVisible()

  await parts(page).getByRole('link', { name: 'Settings' }).click()
  // A new name counts at once. A new limit restarts the database, so it asks first.
  await page.getByLabel('Name', { exact: true }).fill('Orders')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('heading', { name: 'Orders' })).toBeVisible()
  await page.getByLabel('Memory limit in MB').fill('2048')
  await page.getByRole('button', { name: 'Save' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('Orders')
  await question.getByRole('button', { name: 'Save and restart' }).click()
  await expect(question).toHaveCount(0)
  await page.reload()
  await expect(page.getByLabel('Memory limit in MB')).toHaveValue('2048')

  await parts(page).getByRole('link', { name: 'Connect' }).click()
  await page.getByRole('button', { name: 'Change password' }).click()
  await question.getByRole('button', { name: 'Change password' }).click()
  await expect(password).toBeInViewport()
  expect(await password.textContent()).not.toBe(secret)
  await page.getByRole('button', { name: 'I copied it' }).click()
  await expect(password).toHaveCount(0)

  await page.getByRole('button', { name: 'Stop' }).click()
  await question.getByRole('button', { name: 'Stop' }).click()
  await page.getByRole('button', { name: 'Start', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Stop' })).toBeVisible()

  await parts(page).getByRole('link', { name: 'Settings' }).click()
  await page.getByRole('button', { name: 'Delete' }).click()
  await question.getByRole('button', { name: 'Delete' }).click()
  await expect(page.getByText('There are no databases yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('link', { name: 'Orders' })).toBeVisible()
})

test('a problem is shown at its field, also when that was hidden', async ({ page, podnest }) => {
  await start(page, podnest)
  await page.getByRole('link', { name: 'New database' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop DB')
  await page.getByText('More choices').click()
  const username = page.getByLabel('Username')
  await username.fill('root')
  await page.getByText('More choices').click()
  await expect(username).toBeHidden()
  await page.getByRole('button', { name: 'Create database' }).click()
  await expect(username).toBeVisible()
  await expect(username).toHaveAttribute('aria-invalid', 'true')
})

test('PostgreSQL that is open to the internet takes only encrypted connections', async ({
  page,
  podnest,
}) => {
  await start(page, podnest)
  await create(page)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await parts(page).getByRole('link', { name: 'Internet access' }).click()
  await page.getByRole('button', { name: 'Open to the internet' }).click()
  const question = page.getByRole('dialog')
  await expect(question.getByLabel('Encrypt connections (TLS)')).toBeChecked()
  await expect(question).not.toContainText('Switch TLS on in every program')
  await question.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(page.getByText('Connections are always encrypted (TLS).')).toBeVisible()
})

test('opening a database to the internet warns first', async ({ page, podnest }) => {
  await start(page, podnest)
  // It also takes connections without TLS, unlike PostgreSQL.
  await create(page, 'MySQL')
  await page.getByRole('link', { name: 'Open the database' }).click()

  await parts(page).getByRole('link', { name: 'Internet access' }).click()
  await page.getByRole('button', { name: 'Open to the internet' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('Open Shop DB to the internet?')
  await expect(question).toContainText('Anyone in the world')
  await expect(question).not.toContainText('Without TLS')
  await expect(question).toContainText('Switch TLS on in every program')
  await question.getByLabel('Encrypt connections (TLS)').uncheck()
  await expect(question).toContainText('Without TLS')
  await expect(question).not.toContainText('Switch TLS on in every program')
  await question.getByLabel('Encrypt connections (TLS)').check()
  await question.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(page.getByText('Open on port 20000')).toBeVisible()
  await expect(page.getByText('Switch TLS on in every program')).toBeVisible()
  const download = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Download the certificate' }).click()
  expect((await download).suggestedFilename()).toBe('shop-db.pem')
  await page.getByRole('button', { name: 'Close it' }).click()
  await question.getByRole('button', { name: 'Close it' }).click()
  await expect(page.getByText('Closed.')).toBeVisible()
})

test('a database whose image is still coming says so, and the page follows it', async ({
  page,
  podnest,
}) => {
  await start(page, podnest)
  await create(page)
  // Leaving the page earlier would stop the request that makes it.
  await expect(page.getByRole('link', { name: 'Open the database' })).toBeVisible()
  let state = 'downloading'
  await page.route(/\/api\/v1\/services(\/svc_\w+)?(\?|$)/, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const response = await route.fetch()
    const json = await response.json()
    for (const service of json.items ?? [json]) service.database.state = state
    return route.fulfill({ response, json })
  })
  await page.goto(`${podnest.url}/databases`)
  await expect(page.getByText('Downloading', { exact: true })).toBeVisible()
  await page.getByRole('link', { name: 'Shop DB' }).click()
  await expect(page.getByText('Downloading', { exact: true })).toBeVisible()
  // Soon, and not only after the 15 seconds between two looks at a database that runs.
  state = 'running'
  await expect(page.getByText('Running', { exact: true })).toBeVisible({ timeout: 6_000 })
})

test('the list is searched, and a project opens the form with its place', async ({
  page,
  podnest,
}) => {
  await start(page, podnest)
  await create(page)
  await expect(page.getByRole('link', { name: 'Open the database' })).toBeVisible()
  await page.goto(`${podnest.url}/databases`)
  const row = page.getByRole('row', { name: /Shop DB/ })
  await expect(row).toContainText('PostgreSQL 17')
  await page.getByLabel('Find a database').fill('redis')
  await expect(row).toHaveCount(0)
  await page.getByLabel('Find a database').fill('shop / prod')
  await expect(row).toBeVisible()

  const projects = await (await page.request.get(`${podnest.url}/api/v1/projects`)).json()
  const project = projects.items[0].id
  const added = await page.request.post(`${podnest.url}/api/v1/environments`, {
    data: { project_id: project, name: 'staging' },
  })
  expect(added.ok(), await added.text()).toBe(true)
  await page.goto(`${podnest.url}/projects/${project}`)
  await page.getByRole('link', { name: 'staging' }).click()
  await page.getByRole('link', { name: 'New database' }).click()
  await expect(page.getByLabel('Project').locator('option:checked')).toHaveText('Shop / staging')
})

test('SQLite is a file, so its page has no address, password or limits', async ({
  page,
  podnest,
}) => {
  await start(page, podnest)
  await create(page)
  await expect(page.getByRole('link', { name: 'Open the database' })).toBeVisible()
  let asked = 0
  await page.route(/\/connection$/, async (route) => {
    asked += 1
    await route.abort()
  })
  await page.route(/\/api\/v1\/services(\/svc_\w+)?(\?|$)/, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const response = await route.fetch()
    const json = await response.json()
    for (const { database } of json.items ?? [json]) {
      Object.assign(database, { engine: 'sqlite', engine_name: 'SQLite', version: '3' })
    }
    return route.fulfill({ response, json })
  })
  await page.goto(`${podnest.url}/databases`)
  await page.getByRole('link', { name: 'Shop DB' }).click()
  await expect(page.getByText('SQLite is a file, not a server.')).toBeVisible()
  await expect(page.getByText('podnest dev')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Change password' })).toHaveCount(0)
  await expect(parts(page).getByRole('link')).toHaveText(['Connect', 'Settings'])
  await parts(page).getByRole('link', { name: 'Settings' }).click()
  await expect(page.getByLabel('Memory limit in MB')).toHaveCount(0)
  // Only the name goes to the server, and no limit.
  await page.getByLabel('Name', { exact: true }).fill('Notes')
  const sent = page.waitForRequest((request) => request.method() === 'PATCH')
  await page.getByRole('button', { name: 'Save' }).click()
  expect((await sent).postDataJSON()).toEqual({ name: 'Notes' })
  expect(asked).toBe(0)
})
