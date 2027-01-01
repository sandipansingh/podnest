import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const notice = (page: Page) => page.getByRole('dialog', { name: 'You were signed out' })
const newProject = (page: Page) => page.getByRole('dialog', { name: 'New project' })
/** As when somebody comes back to this tab. What is older than 5 seconds is read again. */
const comeBack = (page: Page) =>
  page.evaluate(() => {
    document.dispatchEvent(new Event('visibilitychange', { bubbles: true }))
    window.dispatchEvent(new Event('focus'))
  })

test('after the sign-in ended, a form keeps its text and saves later', async ({
  page,
  podnest,
  context,
}) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  const name = newProject(page).getByLabel('Name', { exact: true })
  await name.fill('My Shop')
  const session = await context.cookies()
  await context.clearCookies()

  // A read in the background no longer leads away.
  await page.waitForTimeout(5_100)
  await comeBack(page)
  await expect(notice(page)).toBeVisible()
  await expect(notice(page).getByRole('link', { name: 'Sign in' })).toHaveAttribute(
    'target',
    '_blank',
  )
  await notice(page).getByRole('button', { name: 'Close' }).click()
  await expect(name).toHaveValue('My Shop')

  // A save says it again, and again keeps the text.
  await newProject(page).getByRole('button', { name: 'Create project' }).click()
  await expect(notice(page)).toBeVisible()

  // Signed in again in another tab, the window goes by itself.
  await context.addCookies(session)
  await comeBack(page)
  await expect(notice(page)).toBeHidden()
  await expect(name).toHaveValue('My Shop')
  await newProject(page).getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name: 'My Shop', level: 1 })).toBeVisible()
})

test('with nothing typed, the sign-in page opens as before', async ({ page, podnest, context }) => {
  await setUp(page, podnest)
  await expect(page.getByText('You have no projects yet.')).toBeVisible()
  await context.clearCookies()
  await page.waitForTimeout(5_100)
  await comeBack(page)
  await expect(page).toHaveURL(/\/sign-in\?next=/)
})

test('somebody else who signs in gets a fresh page', async ({
  page,
  podnest,
  context,
  browser,
}) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const me = await (await page.request.get(`${api}/me`)).json()
  const team_id = me.teams[0].id
  const roles = await (await page.request.get(`${api}/roles?team_id=${team_id}`)).json()
  const role_id = roles.items.find((role: { name: string }) => role.name === 'Admin').id
  const made = await page.request.post(`${api}/invites`, {
    data: { team_id, role_id, email: 'bob@example.com' },
    headers: { origin: podnest.url },
  })
  expect(made.ok(), await made.text()).toBe(true)
  const other = await browser.newContext()
  const bob = await other.newPage()
  const answer = await made.json()
  await bob.goto(new URL((answer.result ?? answer).url, podnest.url).href)
  await bob.getByLabel('Your name').fill('Bob')
  await bob.getByLabel('Password').fill('a long enough password')
  await bob.getByRole('button', { name: 'Create account and join' }).click()
  await expect(bob.getByRole('heading', { name: 'Projects', level: 1 })).toBeVisible()

  await page.getByRole('button', { name: 'New project' }).click()
  await newProject(page).getByLabel('Name', { exact: true }).fill('Only for Ada')
  await context.clearCookies()
  await page.waitForTimeout(5_100)
  await comeBack(page)
  await expect(notice(page)).toBeVisible()

  await context.addCookies(await other.cookies())
  await comeBack(page)
  await expect(page.getByText('Bob', { exact: true })).toBeVisible()
  await expect(notice(page)).toBeHidden()
  await expect(newProject(page)).toBeHidden()
  await other.close()
})

test('"Sign out" also ends the other tabs', async ({ page, podnest, context }) => {
  await setUp(page, podnest)
  const other = await context.newPage()
  await other.goto(`${podnest.url}/projects`)
  await other.getByRole('button', { name: 'New project' }).click()
  await newProject(other).getByLabel('Name', { exact: true }).fill('Only for Ada')
  await page.getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(/\/sign-in/)
  await expect(other).toHaveURL(/\/sign-in/)
  await expect(newProject(other)).toBeHidden()
})

test('a typed password does not stay', async ({ page, podnest, context }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/account`)
  await page.getByRole('button', { name: 'Change password' }).click()
  const password = page.getByLabel('Current password')
  await password.fill('a secret of Ada')
  await context.clearCookies()
  await page.waitForTimeout(5_100)
  await comeBack(page)
  await expect(notice(page)).toBeVisible()
  await expect(password).toHaveValue('')
})
