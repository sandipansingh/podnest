import { expect, setUp, test } from './podnest.ts'

const GUIDE = 'https://docs.nvidia.com/datacenter/tesla/driver-installation-guide/'

test('an app asks for graphics cards, and its server says what is missing', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await page.getByRole('link', { name: 'New app' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Model')
  await page.getByLabel('Repository', { exact: true }).fill('acme/model')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const parts = page.getByRole('navigation', { name: 'Parts' })
  await parts.getByRole('link', { name: 'Settings' }).click()

  const part = page.getByRole('region', { name: 'Graphics cards' })
  await expect(part.getByText('Experimental')).toBeVisible()
  const count = part.getByLabel('How many the app needs')
  await count.fill('2')
  await part.getByRole('button', { name: 'Save graphics cards' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await page.reload()
  await expect(count).toHaveValue('2')

  await expect(part.getByRole('heading', { name: 'Cards of this server' })).toBeVisible()
  // `engine` looks at the server, and it does not run in this test. The question itself is real.
  await expect(part.getByText('Podnest did not look for cards yet.')).toBeVisible()
  const looked = page.waitForResponse((answer) => answer.url().endsWith('/gpus/look'))
  await part.getByRole('button', { name: 'Look for cards' }).click()
  expect((await looked).status()).toBe(200)
  await expect(part.getByText('Looking…')).toBeVisible()
  const card = { id: null, name: 'NVIDIA card', bus: '0000:0a:00.0', apps: [] }
  const problem = `NVIDIA's driver is missing on the server. Install it there: ${GUIDE}`
  await page.route('**/api/v1/servers/*/gpus', (route) =>
    route.fulfill({ json: { looked_at: Date.now(), driver: null, problem, cards: [card] } }),
  )
  await expect(part.getByText("NVIDIA's driver is missing")).toBeVisible()
  await expect(part.getByRole('link', { name: 'guide' })).toHaveAttribute('href', GUIDE)
  await expect(part.getByText('Not used')).toBeVisible()
})
