import { expect, setUp, test } from './podnest.ts'

test('a place for alerts is added, tested, changed, deleted and brought back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers/alerts`)
  await page.getByRole('link', { name: 'Choose where they go' }).click()
  await page.getByRole('button', { name: 'Add a place' }).click()
  await page.getByLabel('Send them with').selectOption('email')
  await page.getByLabel('Name', { exact: true }).fill('On call')
  await page.getByLabel('Server', { exact: true }).fill('smtp.example.com')
  await page.getByLabel('Password (optional)').fill('very secret')
  await page.getByLabel('User name (optional)').fill('podnest')
  await page.getByLabel('From').fill('podnest@example.com')
  await page.getByLabel('To', { exact: true }).fill('ada@example.com')
  await page.getByRole('radio', { name: 'Only what I choose' }).check()
  await page.getByRole('checkbox', { name: 'A site is down, or back' }).check()
  await page.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(page.getByText('Gets: A site is down, or back')).toBeVisible()
  await expect(page.getByText('smtp.example.com')).toBeVisible()
  await expect(page.getByText('very secret')).toHaveCount(0)

  // Only `web` runs in this test, so nothing sends the message.
  await page.getByRole('button', { name: 'Send a test message to On call' }).click()
  await expect(page.getByText(/still on its way/)).toBeVisible({ timeout: 20_000 })

  // A saved password must not be sent to a new address.
  await page.getByRole('button', { name: 'Change On call' }).click()
  const password = page.getByLabel(/^Password/)
  await expect(password).toHaveValue('')
  await expect(page.getByText(/Leave it empty to keep it/)).toBeVisible()
  await page.getByLabel('Server', { exact: true }).fill('mail.example.com')
  await expect(page.getByText(/Fill it in again/)).toBeVisible()
  await password.fill('very secret')
  await page.getByRole('radio', { name: 'Nothing for now' }).check()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('mail.example.com')).toBeVisible()
  await expect(page.getByText('Paused, gets nothing')).toBeVisible()

  await page.getByRole('button', { name: 'Delete On call' }).click()
  const question = page.getByRole('dialog', { name: 'Delete On call?' })
  await question.getByRole('button', { name: 'Delete place' }).click()
  await expect(page.getByText(/No place gets alerts yet/)).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('mail.example.com')).toBeVisible()
})

test('alerts are shown with the name of what is wrong', async ({ page, podnest }) => {
  await setUp(page, podnest)
  // Only `engine` makes alerts, and it does not run here.
  const [server] = (await (await page.request.get(`${podnest.url}/api/v1/servers`)).json()).items
  const at = Date.now() - 3 * 60 * 60 * 1000
  const alert = { id: 'alt_1', team_id: 't', service_id: null, server_id: server.id, opened_at: at }
  await page.route('**/api/v1/alerts?*', (route) => {
    const closed = route.request().url().includes('state=closed')
    const item = closed
      ? { ...alert, rule: 'server.lost', state: 'closed', closed_at: at + 5 * 60 * 1000 }
      : { ...alert, rule: 'disk.full', state: 'open', closed_at: null }
    return route.fulfill({ json: { items: [item], next: null } })
  })
  await page.goto(`${podnest.url}/servers/alerts`)
  await expect(
    page
      .getByRole('region', { name: 'Now' })
      .getByText(`The disk of ${server.name} is almost full`),
  ).toBeVisible()
  const earlier = page.getByRole('region', { name: 'Earlier' })
  await expect(earlier.getByText(`${server.name} did not answer`)).toBeVisible()
  await expect(earlier.getByText(/for 5 min/)).toBeVisible()
})

test('site checks are switched on and off again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers/alerts`)
  await expect(page.getByText('Nothing is wrong right now.')).toBeVisible()
  await expect(page.getByText('Site checks and usage are off.')).toBeVisible()
  await page.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByText('Site checks and usage are on.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Site checks and usage are off.')).toBeVisible()
})
