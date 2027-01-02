import type { Page } from '@playwright/test'
import { copied, expect, type Podnest, setUp, test } from './podnest.ts'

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
  await page.getByRole('button', { name: 'Copy Password' }).click()
  await expect(page.getByRole('status').filter({ hasText: /^Copied$/ })).toBeAttached()
  expect(await copied(page)).toBe(secret)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await expect(page.getByRole('heading', { name: 'Shop DB' })).toBeVisible()
  // With one server, its name says nothing.
  await expect(page.getByText('Memory limit', { exact: true })).toBeVisible()
  await expect(page.getByText('Server', { exact: true })).toHaveCount(0)
  await expect(page.getByText('postgres://app:PASSWORD@shop-db:5432/app')).toBeVisible()
  await expect(page.getByText(secret)).toHaveCount(0)
  await expect(page.getByText(`podnest login ${podnest.url}`)).toBeVisible()
  await expect(page.getByText('podnest db shop-db', { exact: true })).toBeVisible()
  await expect(page.getByText('podnest dev', { exact: true })).toBeVisible()

  await parts(page).getByRole('link', { name: 'Settings' }).click()
  // A new name counts at once. A new limit restarts the database, so it asks first.
  await page.getByLabel('Name', { exact: true }).fill('Orders')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Orders' })).toBeVisible()
  await page.getByLabel('Memory limit in MB').fill('2048')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('Orders')
  await question.getByRole('button', { name: 'Save and restart' }).click()
  await expect(question).toHaveCount(0)
  await page.reload()
  await expect(page.getByLabel('Memory limit in MB')).toHaveValue('2048')

  const own = page.getByLabel('Settings of PostgreSQL')
  await own.fill('port = 1')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await question.getByRole('button', { name: 'Save and restart' }).click()
  await expect(question).toContainText('Podnest sets port itself.')
  await question.getByRole('button', { name: 'Cancel' }).click()
  await own.fill('max_connections = 300')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(question).toContainText('it does not start until you change that back')
  await question.getByRole('button', { name: 'Save and restart' }).click()
  await expect(question).toHaveCount(0)
  await page.reload()
  await expect(own).toHaveValue('max_connections = 300')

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

test('vector search is chosen by name, and fits the version', async ({ page, podnest }) => {
  await start(page, podnest)
  await page.getByRole('link', { name: 'New database' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop DB')
  await page.getByText('More choices').click()
  const extras = page.getByLabel('Extras')
  await extras.selectOption('Vector search (pgvector)')
  await page.getByRole('radio', { name: 'MySQL' }).check({ force: true })
  await expect(extras).toHaveCount(0)
  await page.getByRole('radio', { name: 'PostgreSQL' }).check({ force: true })
  await extras.selectOption('Vector search (pgvector)')
  // The choice stays, with the image of the other version.
  await page.getByLabel('Version').selectOption('17')
  await expect(extras).toHaveValue('pgvector/pgvector:pg17')
  const sent = page.waitForRequest((request) => request.method() === 'POST')
  await page.getByRole('button', { name: 'Create database' }).click()
  expect((await sent).postDataJSON()).toMatchObject({
    database: { engine: 'postgres', version: '17' },
    settings: { image: 'pgvector/pgvector:pg17' },
  })
  await page.getByRole('link', { name: 'Open the database' }).click()

  await parts(page).getByRole('link', { name: 'Settings' }).click()
  await expect(extras).toHaveValue('pgvector/pgvector:pg17')
  await expect(page.getByLabel('Own image', { exact: true })).toHaveCount(0)
  await extras.selectOption('Own image')
  const own = page.getByLabel('Own image', { exact: true })
  await own.fill('someone/postgres:17')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('First run DROP EXTENSION IF EXISTS vector in the database')
  await question.getByRole('button', { name: 'Save and restart' }).click()
  await expect(question).toHaveCount(0)
  await page.reload()
  await expect(extras).toHaveValue('own')
  await expect(own).toHaveValue('someone/postgres:17')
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
  await expect(question).toBeHidden()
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

test('a database is updated to a newer version, and goes back', async ({ page, podnest }) => {
  await start(page, podnest)
  await create(page)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await parts(page).getByRole('link', { name: 'Settings' }).click()
  await expect(page.getByText('PostgreSQL 17', { exact: true })).toBeVisible()
  const question = page.getByRole('dialog')
  await page.getByRole('button', { name: 'Update' }).click()
  // Without a place for the backup there is no update.
  await expect(question).toContainText('There is no place for backups yet.')
  await expect(question.getByRole('button', { name: 'Update' })).toBeDisabled()

  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const store = await page.request.post(`${podnest.url}/api/v1/backup-stores`, {
    data: {
      team_id: me.teams[0].id,
      kind: 'local',
      name: 'This server',
      settings: { folder: '/tmp/podnest-e2e-backups' },
    },
  })
  expect(store.ok(), await store.text()).toBe(true)
  await page.reload()
  await page.getByRole('button', { name: 'Update' }).click()
  await question.getByLabel('New version').selectOption('18')
  await expect(question).toContainText('version 17 goes on with all its data')
  await question.getByRole('button', { name: 'Update' }).click()
  await expect(question).toHaveCount(0)
  await expect(page.getByText('Updating', { exact: true })).toBeVisible()
  await expect(page.getByText('The update runs.')).toBeVisible()

  // There is no `engine` here, so the rest is what it would leave behind.
  const [since, until] = [Date.now() - 60_000, Date.now() + 600_000_000]
  await page.route(/\/api\/v1\/services\/svc_\w+$/, async (route) => {
    const response = await route.fetch()
    const json = await response.json()
    json.database = { ...json.database, state: 'running', version: '18' }
    return route.fulfill({ response, json })
  })
  await page.route(/\/versions$/, (route) =>
    route.fulfill({
      json: {
        version: '18',
        newer: [],
        way_back: { volume_id: 'vol_1', version: '17', image: null, since, until },
      },
    }),
  )
  await expect(page.getByText('PostgreSQL 18', { exact: true })).toBeVisible({ timeout: 6_000 })
  await page.getByRole('button', { name: 'Go back' }).click()
  await expect(question).toContainText('Go back to version 17 of Shop DB?')
  const sent = page.waitForRequest(/\/go-back$/)
  await question.getByRole('button', { name: 'Go back' }).click()
  expect((await sent).postDataJSON()).toEqual({ volume_id: 'vol_1' })
  // The server has no such volume.
  await expect(question).toContainText('there is no way back')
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
  await page.getByRole('button', { name: 'More' }).click()
  await page.getByRole('link', { name: 'New database' }).click()
  await expect(page.getByLabel('Project').locator('option:checked')).toHaveText('Shop / staging')
})

test('an app gets the file of a SQLite database', async ({ page, podnest }) => {
  await start(page, podnest)
  await page.getByRole('link', { name: 'New database' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Orders')
  await page.getByRole('radio', { name: 'SQLite' }).check({ force: true })
  await expect(page.getByText('More choices')).toHaveCount(0)
  await page.getByRole('button', { name: 'Create database' }).click()
  // It has no secret, so nothing is shown "only once".
  await expect(page.getByText('Next, give it to an app.')).toBeVisible()
  await expect(page.getByText('Copy this now')).toHaveCount(0)
  await page.getByRole('link', { name: 'Open the database' }).click()

  await expect(page.getByText('SQLite is a file, not a server.')).toBeVisible()
  await expect(page.getByText('podnest dev')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Change password' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Stop' })).toHaveCount(0)
  await expect(parts(page).getByRole('link', { name: 'Internet access' })).toHaveCount(0)

  const environments = await page.request.get(`${podnest.url}/api/v1/environments`)
  const app = await page.request.post(`${podnest.url}/api/v1/services`, {
    data: {
      environment_id: (await environments.json()).items[0].id,
      kind: 'app',
      name: 'Web',
    },
  })
  expect(app.ok(), await app.text()).toBe(true)
  const question = page.getByRole('dialog')
  await page.getByRole('button', { name: 'Give it to an app' }).click()
  await question.getByLabel('App', { exact: true }).selectOption('Web')
  const folder = question.getByLabel('Folder in the app')
  await folder.fill('/etc')
  await question.getByRole('button', { name: 'Give it' }).click()
  await expect(folder).toHaveAttribute('aria-invalid', 'true')
  await folder.fill('/srv/db')
  await question.getByRole('button', { name: 'Give it' }).click()
  await expect(page.getByRole('row', { name: /Web/ })).toContainText('/srv/db/app.db')
  await expect(page.getByText('with its next deploy or restart')).toBeVisible()

  // The database stays while an app has its file.
  await parts(page).getByRole('link', { name: 'Settings' }).click()
  await expect(page.getByLabel('Memory limit in MB')).toHaveCount(0)
  await page.getByRole('button', { name: 'Delete' }).click()
  await question.getByRole('button', { name: 'Delete' }).click()
  await expect(question).toContainText('These apps still have the folder of this database: Web')
  await question.getByRole('button', { name: 'Cancel' }).click()

  await parts(page).getByRole('link', { name: 'Connect' }).click()
  await page.getByRole('button', { name: 'Take it away from Web' }).click()
  await question.getByRole('button', { name: 'Take away' }).click()
  await expect(page.getByText('No app has this file yet.')).toBeVisible()
})

test('a MongoDB gets transactions with one choice', async ({ page, podnest }) => {
  await start(page, podnest)
  await page.getByRole('link', { name: 'New database' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop DB')
  await page.getByText('More choices').click()
  await expect(page.getByLabel('Transactions and change streams')).toHaveCount(0)
  await page.getByRole('radio', { name: 'MongoDB' }).check({ force: true })
  await page.getByLabel('Transactions and change streams').check()
  await page.getByRole('button', { name: 'Create database' }).click()
  await page.getByRole('link', { name: 'Open the database' }).click()
  await expect(page.getByText('replicaSet=podnest&directConnection=true')).toBeVisible()
  await parts(page).getByRole('link', { name: 'Settings' }).click()
  await expect(page.getByLabel('Settings of MongoDB')).toHaveValue(
    'replication.replSetName = podnest',
  )
  await page.getByLabel('Settings of MongoDB').fill('')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText('deploy each app that uses it again')
})

test('the certificate names the address, and a new one names another', async ({ page, podnest }) => {
  await start(page, podnest)
  await create(page)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await parts(page).getByRole('link', { name: 'Internet access' }).click()
  await page.getByRole('button', { name: 'Open to the internet' }).click()
  const question = page.getByRole('dialog')
  await question.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(question).toHaveCount(0)
  // This server has no address of its own yet.
  await expect(page.getByText('It does not name the address of the server.')).toBeVisible()
  await page.getByRole('button', { name: 'New certificate' }).click()
  await question.getByLabel('Another address').fill('not a domain')
  await question.getByRole('button', { name: 'New certificate' }).click()
  await expect(question).toContainText('This is not a domain.')
  await question.getByLabel('Another address').fill('db.shop.com')
  await question.getByRole('button', { name: 'New certificate' }).click()
  await expect(question).toHaveCount(0)
  await expect(page.getByText('It is good for db.shop.com.')).toBeVisible()
  // The next one keeps the address, unless somebody takes it away.
  await page.getByRole('button', { name: 'New certificate' }).click()
  await expect(question.getByLabel('Another address')).toHaveValue('db.shop.com')
  await question.getByRole('button', { name: 'New certificate' }).click()
  await expect(question).toHaveCount(0)
  await expect(page.getByText('It is good for db.shop.com.')).toBeVisible()
})

test('a database is emptied, and its data comes back', async ({ page, podnest }) => {
  await start(page, podnest)
  await create(page)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await parts(page).getByRole('link', { name: 'Settings' }).click()
  const question = page.getByRole('dialog')
  await page.getByRole('button', { name: 'Empty', exact: true }).click()
  await expect(question).toContainText('Empty Shop DB?')
  await expect(question).toContainText('For 7 days you can go back')
  // There is no `engine` here, so it never started.
  await question.getByRole('button', { name: 'Empty' }).click()
  await expect(question).toContainText('has not started yet, so it is still empty')

  // The rest is what an emptied one would answer.
  const [since, until] = [Date.now() - 60_000, Date.now() + 600_000_000]
  await page.route(/\/empty$/, (route) =>
    route.fulfill({ json: { id: 'svc_1', audit_event_id: 'aud_1' } }),
  )
  await page.route(/\/versions$/, (route) =>
    route.fulfill({
      json: {
        version: '17',
        newer: ['18'],
        way_back: { volume_id: 'vol_1', version: '17', image: null, since, until },
      },
    }),
  )
  await question.getByRole('button', { name: 'Empty' }).click()
  await expect(question).toHaveCount(0)
  await expect(page.getByText('Shop DB was emptied.')).toBeVisible()
  await expect(page.getByText('is still there.')).toBeVisible()
  await page.getByRole('button', { name: 'Go back' }).click()
  await expect(question).toContainText('Bring back the data of Shop DB?')
})

test('only some addresses reach an open database', async ({ page, podnest }) => {
  await start(page, podnest)
  await create(page)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await parts(page).getByRole('link', { name: 'Internet access' }).click()
  await page.getByRole('button', { name: 'Open to the internet' }).click()
  const question = page.getByRole('dialog')
  await question.getByLabel('Only these addresses').fill('shop.com')
  await question.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(question).toContainText('is not an IP address')
  await question.getByLabel('Only these addresses').fill('203.0.113.7\n2001:db8::/32')
  await question.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(question).toHaveCount(0)
  await expect(page.getByText('203.0.113.7, 2001:db8::/32')).toBeVisible()
  await page.getByRole('button', { name: 'Change addresses' }).click()
  await expect(question.getByLabel('Only these addresses')).toHaveValue(
    '203.0.113.7\n2001:db8::/32',
  )
  await question.getByLabel('Only these addresses').fill('')
  await question.getByRole('button', { name: 'Save' }).click()
  await expect(question).toHaveCount(0)
  await expect(page.getByText('Every address can connect from outside.')).toBeVisible()

  // An Admin can still open and close it, but not set the list.
  await page.route('**/api/v1/settings', (route) =>
    route.fulfill({ status: 403, json: { error: { code: 'forbidden', message: 'No.' } } }),
  )
  await page.reload()
  await expect(page.getByText('Only an Owner of the first team')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Change addresses' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Close it' }).click()
  await question.getByRole('button', { name: 'Close it' }).click()
  await page.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(question.getByLabel('Port')).toBeVisible()
  await expect(question.getByLabel('Only these addresses')).toHaveCount(0)
})
