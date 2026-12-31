import { expect, setUp, test } from './podnest.ts'

test('the page of an app shows what it uses, and says when nothing was measured', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill('My Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await page.getByRole('link', { name: 'New app' }).first().click()
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const parts = page.getByRole('navigation', { name: 'Parts' })
  await parts.getByRole('link', { name: 'Usage' }).click()
  await expect(page.getByText('Nothing was measured yet.')).toBeVisible()

  // Nothing runs here, so the numbers of `engine` are played.
  const sample = (at: number, cpu_milli: number, mb: number) => ({
    at,
    cpu_milli,
    memory_bytes: mb * 1024 ** 2,
  })
  await page.route('**/services/*/usage?*', (route) =>
    route.fulfill({
      json: { items: [sample(1_798_696_800_000, 250, 128), sample(1_798_696_740_000, 1500, 96)] },
    }),
  )
  await page.reload()
  await expect(page.getByRole('row', { name: 'CPU' })).toContainText('0.25 cores1.5 coresNone')
  await expect(page.getByRole('row', { name: 'Memory' })).toContainText('128 MB128 MB')
})
