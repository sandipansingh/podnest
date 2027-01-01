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
