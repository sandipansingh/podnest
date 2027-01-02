import { expect, setUp, test } from './podnest.ts'

test('an owner chooses how long the history is kept, and takes it back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const saved = async () =>
    (await (await page.request.get(`${podnest.url}/api/v1/audit-events/limit`)).json()).days
  await page.goto(`${podnest.url}/history`)
  const part = page.getByRole('region', { name: 'How long the history is kept' })
  await expect(part).toContainText('For good')
  expect(await saved()).toBeNull()
  await part.getByRole('button', { name: 'Change' }).click()
  const window = page.getByRole('dialog', { name: 'How long the history is kept' })
  await expect(window).toContainText('for the first time in 7 days')
  await window.getByLabel('Keep records for').selectOption('1 year')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(part).toContainText('1 year')
  await expect(part).toContainText('Older records are deleted from')
  expect(await saved()).toBe(365)
  await expect(page.getByRole('button', { name: 'History limit: set' })).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(part).toContainText('For good')
  expect(await saved()).toBeNull()
})
