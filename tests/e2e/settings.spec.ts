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
  await logo.setInputFiles({
    name: 'a.png',
    mimeType: 'image/png',
    buffer: Buffer.from('no'),
  })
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

  await page.getByRole('link', { name: 'Updates' }).click()
  // The engine does not run in this test.
  await expect(page.getByText('The part of Podnest that runs apps does not answer.')).toBeVisible()
  await expect(page.getByRole('button', { name: /automatic updates/ })).toHaveCount(0)
})

test('the Prometheus page is switched on and off', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings`)
  const read = () => page.request.get(`${podnest.url}/api/v1/metrics`)
  const before = await (await read()).text()
  await page.getByRole('button', { name: 'Switch the Prometheus page on' }).click()
  await expect(page.getByText(`${podnest.url}/api/v1/metrics`)).toBeVisible()
  expect(await (await read()).text()).not.toBe(before)
  await page.getByRole('button', { name: 'Switch the Prometheus page off' }).click()
  await expect(page.getByText('Nobody can read it while it is off.')).toBeVisible()
  expect(await (await read()).text()).toBe(before)
})
