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

async function create(page: Page) {
  await page.getByRole('link', { name: 'New database' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop DB')
  await page.getByLabel('Kind').selectOption('postgres')
  await page.getByLabel('Version').selectOption('17')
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
  await page.getByRole('link', { name: 'Open the database' }).click()
  await expect(page.getByRole('heading', { name: 'Shop DB' })).toBeVisible()
  await expect(page.getByText('postgres://app:PASSWORD@shop-db:5432/app')).toBeVisible()
  await expect(page.getByText(secret)).toHaveCount(0)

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

  await page.getByRole('button', { name: 'Change password' }).click()
  await question.getByRole('button', { name: 'Change password' }).click()
  await expect(password).toBeVisible()
  expect(await password.textContent()).not.toBe(secret)
  await page.getByRole('button', { name: 'I copied it' }).click()
  await expect(password).toHaveCount(0)

  await page.getByRole('button', { name: 'Stop' }).click()
  await question.getByRole('button', { name: 'Stop' }).click()
  await page.getByRole('button', { name: 'Start', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Stop' })).toBeVisible()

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

test('opening a database to the internet warns first', async ({ page, podnest }) => {
  await start(page, podnest)
  await create(page)
  await page.getByRole('link', { name: 'Open the database' }).click()

  await page.getByRole('button', { name: 'Open to the internet' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('Anyone in the world')
  await expect(question).not.toContainText('Without TLS')
  await expect(question).toContainText('Switch TLS on in every program')
  await question.getByRole('button', { name: 'Cancel' }).click()
  await page.getByLabel('Encrypt connections (TLS)').uncheck()
  await page.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(question).toContainText('Without TLS')
  await expect(question).not.toContainText('Switch TLS on in every program')
  await question.getByRole('button', { name: 'Cancel' }).click()

  await page.getByLabel('Encrypt connections (TLS)').check()
  await page.getByRole('button', { name: 'Open to the internet' }).click()
  await question.getByRole('button', { name: 'Open to the internet' }).click()
  await expect(page.getByText('20000')).toBeVisible()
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
