import { expect, setUp, test } from './podnest.ts'

test('an account is saved, changed, deleted and brought back, and its token stays hidden', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Connections' }).click()
  await page.getByRole('button', { name: 'New connection' }).click()
  await page.getByLabel('Provider').selectOption('git/gitea')
  await page.getByLabel('Name', { exact: true }).fill('Our Gitea')
  const address = page.getByLabel(/address/i)
  const token = page.getByLabel(/token/i)
  await address.fill('https://git.example.com')
  await token.fill('very secret')
  await page.getByRole('button', { name: 'Save connection' }).click()
  await expect(page.getByText('Our Gitea', { exact: true })).toBeVisible()
  await expect(page.getByText('Not used yet')).toBeVisible()

  // A saved token must not be sent to a new address.
  await page.getByRole('button', { name: 'Change Our Gitea' }).click()
  await expect(token).toHaveValue('')
  await address.fill('https://git2.example.com')
  await expect(page.getByText(/Fill it in again/)).toBeVisible()
  await token.fill('very secret')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await page.getByRole('button', { name: 'Change Our Gitea' }).click()
  await expect(address).toHaveValue('https://git2.example.com')
  await page.getByRole('button', { name: 'Cancel' }).click()

  await page.getByRole('button', { name: 'Delete Our Gitea' }).click()
  const question = page.getByRole('dialog', { name: 'Delete the connection Our Gitea?' })
  await question.getByRole('button', { name: 'Delete connection' }).click()
  await expect(page.getByText('There are no connections yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Our Gitea', { exact: true })).toBeVisible()
})
