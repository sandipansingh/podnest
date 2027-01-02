import { expect, setUp, test } from './podnest.ts'

test("an app gets the server's own network after a warning, and gives it back", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Home')
  await page.getByRole('button', { name: 'Create project' }).click()
  await page.getByRole('link', { name: 'New app' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Assistant')
  await page.getByLabel('Repository', { exact: true }).fill('acme/assistant')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const parts = page.getByRole('navigation', { name: 'Parts' })
  await parts.getByRole('link', { name: 'Settings' }).click()

  // An app with an address does not fit, and the page says what to change.
  const part = page.getByRole('region', { name: "The server's own network" })
  await expect(part.getByText('First change two settings')).toBeVisible()
  await expect(part.getByRole('button', { name: 'Switch on' })).toBeDisabled()
  await page.getByLabel('Who can open it').selectOption('nobody')
  await page.getByLabel('Stop the old version first').check()
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(part.getByText('First change two settings')).toBeHidden()

  await part.getByRole('button', { name: 'Switch on' }).click()
  const question = page.getByRole('dialog')
  await expect(question.getByText('databases of all teams')).toBeVisible()
  await question.getByRole('button', { name: 'Switch on' }).click()
  await expect(part.getByText('On. The app opens its ports')).toBeVisible()
  await page.reload()
  await part.getByRole('button', { name: 'Switch off' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch off' }).click()
  await expect(part.getByText('Off. The app is in the network')).toBeVisible()
})
