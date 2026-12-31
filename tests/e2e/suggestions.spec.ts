import type { Page } from '@playwright/test'
import { expect, setUp, test, type Podnest } from './podnest.ts'

const list = (page: Page) => page.getByRole('listbox', { name: 'Suggestions' })

const openPlan = async (page: Page, podnest: Podnest) => {
  await setUp(page, podnest)
  const { teams } = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  await page.route('**/api/v1/backup-stores*', (route) =>
    route.fulfill({
      json: { items: [{ id: 'bks_1', team_id: teams[0].id, name: 'Local', provider: 'local' }] },
    }),
  )
  await page.goto(`${podnest.url}/backups/plans`)
  await page.getByRole('button', { name: 'New plan' }).first().click()
  return page.getByRole('combobox', { name: 'Time zone' })
}

test('a field helps to find a name in our own list', async ({ page, podnest }) => {
  const field = await openPlan(page, podnest)
  // A click shows all of them, also when something stands there already.
  await field.click()
  await expect(list(page).getByRole('option').nth(20)).toBeAttached()
  await field.fill('kolk')
  await expect(list(page).getByRole('option')).toHaveText(['Asia/Kolkata'])
  await list(page).getByRole('option').click()
  await expect(field).toHaveValue('Asia/Kolkata')
  await expect(field).toBeFocused()
  await expect(list(page)).toBeHidden()

  // By keyboard. Enter takes the name and does not send the form.
  await field.fill('new york')
  await field.press('ArrowDown')
  await field.press('Enter')
  await expect(field).toHaveValue('America/New_York')
  // Escape closes only the list.
  await field.fill('europe')
  await expect(list(page)).toBeVisible()
  await field.press('Escape')
  await expect(list(page)).toBeHidden()
  await expect(field).toBeVisible()
  // Going on closes it too, and what was typed stays.
  await field.fill('europe/b')
  await field.press('Tab')
  await expect(list(page)).toBeHidden()
  await expect(field).toHaveValue('europe/b')
})

test('the history has our own calendar', async ({ page, podnest }) => {
  await page.clock.setFixedTime(new Date('2026-12-31T10:00:00'))
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/history`)
  const from = page.getByRole('button', { name: /^From:/ })
  const until = page.getByRole('button', { name: /^Until:/ })
  const calendar = page.getByRole('dialog', { name: 'From' })

  await from.click()
  await expect(calendar.getByText('December 2026')).toBeVisible()
  await expect(calendar.getByRole('button', { name: '31 December 2026' })).toBeFocused()
  await calendar.getByRole('button', { name: 'Month before' }).click()
  const asked = page.waitForRequest((request) => request.url().includes('from='))
  await calendar.getByRole('button', { name: '30 November 2026' }).click()
  await asked
  await expect(calendar).toBeHidden()
  await expect(from).toHaveText('30 Nov 2026')
  await expect(from).toBeFocused()

  // By keyboard. The end cannot be before the start.
  await until.press('Enter')
  await page.keyboard.press('PageUp')
  await page.keyboard.press('PageUp')
  await expect(page.locator('[data-day="2026-11-30"]')).toBeFocused()
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Enter')
  await expect(until).toHaveText('7 Dec 2026')

  await until.click()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toBeHidden()
  await expect(until).toBeFocused()
  await from.click()
  await calendar.getByRole('button', { name: 'Clear' }).click()
  await expect(from).toHaveText('Any day')
})

test.describe('on a phone', () => {
  test.use({ viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true })
  test('the calendar stays inside the screen', async ({ page, podnest }) => {
    await setUp(page, podnest)
    await page.goto(`${podnest.url}/history`)
    await page.getByRole('button', { name: /^Until:/ }).tap()
    const calendar = page.getByRole('dialog', { name: 'Until' })
    await expect(calendar).toBeInViewport({ ratio: 1 })
    await calendar.getByRole('button', { name: 'Today' }).tap()
    await expect(calendar).toBeHidden()
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(360)
  })
})
