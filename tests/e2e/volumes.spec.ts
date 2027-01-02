import { expect, setUp, test } from './podnest.ts'

test('an app gets a volume, which is changed, deleted and brought back', async ({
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
  await parts.getByRole('link', { name: 'Volumes' }).click()
  await expect(page.getByText('This app has no volumes yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Add volume' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Uploads')
  const folder = page.getByLabel('Folder in the app')
  await folder.fill('/etc')
  await page.getByRole('button', { name: 'Add volume' }).click()
  await expect(folder).toHaveAttribute('aria-invalid', 'true')
  await folder.fill('/app/uploads')
  await page.getByRole('button', { name: 'Add volume' }).click()
  await expect(page.getByText('/app/uploads', { exact: true })).toBeVisible()

  await page.getByRole('button', { name: 'Change Uploads' }).click()
  await folder.fill('/app/pictures')
  const owner = page.getByLabel('Owner of the files')
  await owner.fill('node')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(owner).toHaveAttribute('aria-invalid', 'true')
  await owner.fill('1000')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('/app/pictures', { exact: true })).toBeVisible()
  await expect(page.getByText('Files belong to 1000:1000')).toBeVisible()

  await page.getByRole('button', { name: 'Delete Uploads' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete volume' }).click()
  await expect(page.getByText('This app has no volumes yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('/app/pictures', { exact: true })).toBeVisible()

  await page.getByRole('main').getByRole('link', { name: 'set up backups' }).click()
  await expect(parts.getByRole('link', { name: 'Backups' })).toHaveAttribute('aria-current', 'page')
  await expect(page.getByText('There is no backup of its volumes yet.')).toBeVisible()
})
