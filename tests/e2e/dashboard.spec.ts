import { expect, setUp, signIn, test } from './podnest.ts'

test.beforeEach(({ page }) => {
  // For example something the page's content policy blocks.
  page.on('console', (message) => {
    const expected = /Failed to load resource/.test(message.text())
    expect.soft(message.type() === 'error' && !expected, message.text()).toBe(false)
  })
  page.on('pageerror', (error) => expect.soft(error, String(error)).toBeUndefined())
})

test('a new owner sets up, signs in and creates a project', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await expect(page).toHaveURL(`${podnest.url}/projects`)

  await page.getByRole('button', { name: 'Sign out' }).click()
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
  await signIn(page, 'not the password')
  await expect(page.getByRole('alert')).toBeVisible()
  await signIn(page)

  await expect(page.getByText('You have no projects yet.')).toBeVisible()
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name').fill('My Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name: 'My Shop' })).toBeVisible()

  await page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('link', { name: 'Projects' })
    .click()
  await expect(page.getByRole('listitem').filter({ hasText: 'My Shop' })).toBeVisible()
})

test('the first team gets its name at the setup', async ({ page, podnest }) => {
  await page.goto(`${podnest.url}/setup?token=${podnest.token}`)
  await page.getByLabel('Your name').fill('Ada')
  await page.getByLabel('Email').fill('ada@example.com')
  await page.getByLabel('Password').fill('correct horse battery')
  await page.getByLabel('Team name').fill('Acme')
  await page.getByRole('button', { name: 'Create account' }).click()
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  expect(me.name).toBe('Ada')
  expect(me.teams[0].name).toBe('Acme')
})

test('a screen whose route is not built says so', async ({ page, podnest }) => {
  await setUp(page, podnest)
  // Answered here, because sooner or later every real route is built.
  const error = { code: 'not_built_yet', message: 'This is planned, but not built yet.' }
  await page.route('**/api/v1/backups*', (route) => route.fulfill({ status: 501, json: { error } }))
  await page.getByRole('link', { name: 'Backups' }).click()
  await expect(page.getByRole('heading', { name: 'Backups' })).toBeVisible()
  await expect(page.getByText('Planned')).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('someone who is not signed in comes back to the page they asked for', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  await page.goto(`${podnest.url}/backups`)
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
  await signIn(page)
  await expect(page).toHaveURL(`${podnest.url}/backups`)
})

test('the setup link works only once', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  await page.goto(`${podnest.url}/setup?token=${podnest.token}`)
  await page.getByLabel('Your name').fill('Eve')
  await page.getByLabel('Email').fill('eve@example.com')
  await page.getByLabel('Password').fill('another long password')
  await page.getByRole('button', { name: 'Create account' }).click()
  await expect(page.getByRole('alert')).toBeVisible()
})
