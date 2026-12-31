import type { Page } from '@playwright/test'
import { expect, setUp, test, type Podnest } from './podnest.ts'

const openForm = async (page: Page, podnest: Podnest) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/connections`)
  await page.getByRole('button', { name: 'New connection' }).click()
  return page.getByRole('combobox', { name: 'Provider' })
}
const menu = (page: Page) => page.getByRole('listbox', { name: 'Provider' })
const chosenText = (page: Page) =>
  page.getByRole('combobox', { name: 'Provider' }).evaluate((element) => {
    const { options, selectedIndex } = element as HTMLSelectElement
    return options[selectedIndex]?.text
  })
/** Clicks where the field is, as a person does. */
const clickOn = async (page: Page) => {
  const box = (await page.getByRole('combobox', { name: 'Provider' }).boundingBox())!
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2)
}

test('a dropdown opens our own menu, and a click chooses', async ({ page, podnest }) => {
  const field = await openForm(page, podnest)
  await clickOn(page)
  await expect(menu(page)).toBeVisible()
  await expect(menu(page).getByText('Git hosts')).toBeVisible()
  await expect(menu(page).getByText('Choose one')).toHaveCount(0)
  await menu(page).getByRole('option', { name: 'Forgejo' }).click()
  await expect(menu(page)).toBeHidden()
  expect(await chosenText(page)).toBe('Forgejo')
  // The form knows it too.
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Forgejo')
  await clickOn(page)
  await expect(menu(page).getByRole('option', { name: 'Forgejo' })).toHaveAttribute(
    'aria-selected',
    'true',
  )
  // A second click, or one beside it, closes it.
  await clickOn(page)
  await expect(menu(page)).toBeHidden()
  await clickOn(page)
  await page.mouse.click(5, 5)
  await expect(menu(page)).toBeHidden()
  await expect(field).toBeVisible()
})

test('a dropdown works by keyboard, without a line around it', async ({ page, podnest }) => {
  const field = await openForm(page, podnest)
  await field.press('ArrowDown')
  await expect(menu(page)).toBeFocused()
  for (const part of [field, menu(page)])
    expect(await part.evaluate((element) => getComputedStyle(element).outlineStyle)).toBe('none')
  const active = menu(page).locator('[data-active]')
  await expect(active).toHaveText('Any Git address')
  await page.keyboard.press('ArrowDown')
  await expect(active).toHaveText('Azure DevOps')
  await page.keyboard.type('gitl')
  await expect(active).toHaveText('GitLab')
  await page.keyboard.press('Enter')
  await expect(menu(page)).toBeHidden()
  await expect(field).toBeFocused()
  expect(await chosenText(page)).toBe('GitLab')

  // Escape closes only the menu, not the window around it, and changes nothing.
  await field.press('Space')
  await page.keyboard.press('End')
  await page.keyboard.press('Escape')
  await expect(menu(page)).toBeHidden()
  await expect(field).toBeFocused()
  expect(await chosenText(page)).toBe('GitLab')

  await field.press('Enter')
  await expect(menu(page)).toBeVisible()
  await page.keyboard.press('Tab')
  await expect(menu(page)).toBeHidden()
  await expect(page.getByLabel('Name', { exact: true })).toBeFocused()
})

test.describe('on a phone', () => {
  test.use({ viewport: { width: 390, height: 600 }, hasTouch: true, isMobile: true })
  test('the menu stays inside the screen, and a tap chooses', async ({ page, podnest }) => {
    const field = await openForm(page, podnest)
    const box = (await field.boundingBox())!
    await page.touchscreen.tap(box.x + 40, box.y + 20)
    await expect(menu(page)).toBeInViewport({ ratio: 1 })
    await menu(page).getByRole('option', { name: 'Gitea' }).tap()
    await expect(menu(page)).toBeHidden()
    expect(await chosenText(page)).toBe('Gitea')
  })
})
