import { expect, setUp, test } from './podnest.ts'

test('how an app is built is chosen, checked and saved', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await page.getByRole('link', { name: 'New app' }).first().click()
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const parts = page.getByRole('navigation', { name: 'Parts' })
  await parts.getByRole('link', { name: 'Settings' }).click()

  const method = page.getByLabel('How to build')
  const save = async () => {
    await page.getByRole('button', { name: 'Save settings' }).click()
    await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
    await page.reload()
  }

  await page.getByLabel('Install command').fill('npm ci')
  await page.getByLabel('Build command').fill('npm run site')
  await page.getByLabel('Output folder').fill('../dist')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByLabel('Output folder')).toHaveAttribute('aria-invalid', 'true')
  await page.getByLabel('Output folder').fill('dist')
  await save()
  await expect(page.getByLabel('Build command')).toHaveValue('npm run site')
  await expect(page.getByLabel('Output folder')).toHaveValue('dist')

  await method.selectOption('Dockerfile')
  await expect(page.getByLabel('Build command')).toBeHidden()
  await page.getByLabel('Stage', { exact: true }).fill('web')
  await save()
  await expect(page.getByLabel('Stage', { exact: true })).toHaveValue('web')

  await method.selectOption('Finished files, without a build')
  await page.getByLabel('Single-page app').check()
  await save()
  await expect(page.getByLabel('Single-page app')).toBeChecked()
  await expect(page.getByLabel('Folder with the files')).toHaveValue('dist')
})
