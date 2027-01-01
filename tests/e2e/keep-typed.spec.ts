import type { Page } from '@playwright/test'
import { expect, setUp, test, type Podnest } from './podnest.ts'

const question = (page: Page) => page.getByRole('dialog', { name: 'Close without saving?' })
const escape = (page: Page) => page.keyboard.press('Escape')

const openForm = async (page: Page, podnest: Podnest) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/connections`)
  const form = page.getByRole('dialog', { name: 'New connection' })
  const open = async () => {
    await page.getByRole('button', { name: 'New connection' }).click()
    await page.getByLabel('Provider').selectOption('Gitea')
    return form.getByLabel('Name', { exact: true })
  }
  return { form, open }
}

test('a window asks before typed text is lost', async ({ page, podnest }) => {
  const { form, open } = await openForm(page, podnest)
  // Nothing typed, so nothing to ask. What Podnest wrote itself does not count.
  let name = await open()
  await name.focus()
  await escape(page)
  await expect(form).toBeHidden()

  // Typed and taken back is the same.
  name = await open()
  const before = await name.inputValue()
  await name.fill('Ours')
  await name.fill(before)
  await escape(page)
  await expect(form).toBeHidden()

  name = await open()
  await name.fill('Ours')
  await escape(page)
  await expect(question(page)).toBeVisible()
  await expect(question(page).getByRole('button', { name: 'Keep writing' })).toBeFocused()
  // More of them close only the question and open it again, however fast.
  for (let i = 0; i < 6; i++) await escape(page)
  await expect(question(page)).toBeVisible()
  await escape(page)
  await expect(question(page)).toBeHidden()
  await expect(name).toHaveValue('Ours')
  await expect(name).toBeFocused()

  await escape(page)
  await question(page).getByRole('button', { name: 'Keep writing' }).click()
  await expect(name).toHaveValue('Ours')
  // Also when the keyboard is on no field.
  await form.getByRole('heading', { name: 'New connection' }).click()
  await escape(page)
  await question(page).getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  // The button says what it does, so it does not ask.
  name = await open()
  await name.fill('Ours')
  await form.getByRole('button', { name: 'Cancel' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('a saved window does not ask', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).first().click()
  await page.getByRole('dialog').getByLabel('Name').fill('Shop')
  await page.getByRole('dialog').getByRole('button', { name: 'Create' }).click()
  await expect(page.getByRole('heading', { name: 'Shop', level: 1 })).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
})
