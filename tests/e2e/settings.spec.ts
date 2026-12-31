import { expect, setUp, test } from './podnest.ts'

test('a changed name can be taken back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings`)
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('Acme')
  await page.getByRole('button', { name: 'Save look' }).click()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(name).toHaveValue('')
})

test('a file that cannot be a logo is refused', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings`)
  const logo = page.getByLabel('Logo', { exact: true })
  await logo.setInputFiles({
    name: 'a.svg',
    mimeType: 'image/svg+xml',
    buffer: Buffer.from('<svg/>'),
  })
  await expect(page.getByText('The logo must be a PNG, JPEG or WebP picture.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save look' })).toBeDisabled()

  // Only the server looks into the file.
  await logo.setInputFiles({ name: 'a.png', mimeType: 'image/png', buffer: Buffer.from('no') })
  await page.getByRole('button', { name: 'Save look' }).click()
  await expect(page.getByText(/must be a PNG, JPEG or WebP picture, as data/)).toBeVisible()
})

test('people outside the first team see no settings of the install', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.route('**/api/v1/settings', (route) =>
    route.fulfill({
      status: 403,
      json: { error: { code: 'forbidden', message: 'You may not do this.' } },
    }),
  )
  await page.goto(`${podnest.url}/settings`)
  await expect(page.getByText(/Only people in its first team can see them/)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save look' })).toHaveCount(0)
  // The engine does not run in this test.
  await expect(page.getByText('The part of Podnest that runs apps does not answer.')).toBeVisible()
})
