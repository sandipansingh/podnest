import { expect, setUp, test } from './podnest.ts'

test('the search opens a page with the keyboard alone', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.keyboard.press('Control+k')
  const field = page.getByRole('combobox', { name: 'Search projects, apps and pages' })
  await field.fill('server')
  const chosen = page.getByRole('option', { selected: true })
  await expect(chosen).toContainText('Servers')
  // A screen reader follows this one, so it must be the ID of what is chosen, without spaces.
  const id = await chosen.getAttribute('id')
  expect(id).not.toContain(' ')
  await expect(field).toHaveAttribute('aria-activedescendant', id!)
  await field.press('Enter')
  await expect(page.getByRole('heading', { name: 'Servers', level: 1 })).toBeVisible()
  await expect(field).toBeHidden()
})
