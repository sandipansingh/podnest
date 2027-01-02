import { expect, setUp, test } from './podnest.ts'

const MB = 1024 ** 2
const app = {
  id: 'svc_old',
  name: 'Old campaign',
  project_id: 'prj_1',
  project_name: 'Acme',
  environment_name: 'Production',
  unvisited: { days: 30, requests: 412, memory_bytes: 210 * MB },
  memory: null,
}

test('names apps that nobody visits and limits that are too high', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/room-to-save`)
  await expect(page.getByText('No app runs yet.')).toBeVisible()

  const memory = { limit_mb: 2048, most_mb: 290, enough_mb: 512, days: 30 }
  await page.route('**/api/v1/room-to-save', (route) =>
    route.fulfill({
      json: {
        apps: [app, { ...app, id: 'svc_api', name: 'Shop API', unvisited: null, memory }],
        running: 9,
        measured: 9,
        counted: 4,
      },
    }),
  )
  await page.reload()
  const rows = page.getByRole('list', { name: 'Room to save' }).getByRole('listitem')
  await expect(rows.nth(0)).toContainText('No person opened a page in 30 days.')
  await expect(rows.nth(0)).toContainText('Programs asked 412 times')
  await expect(rows.nth(1)).toContainText('A limit of 512 MB is enough.')
  await expect(page.getByText('Visitors: 4 of 9 running apps')).toBeVisible()
  await rows.nth(1).getByRole('link', { name: 'Shop API' }).click()
  await expect(page).toHaveURL(/\/projects\/prj_1\/apps\/svc_api\/settings$/)
})
