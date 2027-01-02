import { expect, setUp, test } from './podnest.ts'

const DAY = 86_400_000
const now = Date.now()
const app = {
  id: 'svc_shop',
  name: 'Shop',
  kind: 'app',
  environment_name: 'Production',
  uptime: 99.98,
  checked_days: 30,
  deploys: 12,
  failed_deploys: 1,
  backups: 30,
  failed_backups: 0,
  last_backup_at: now - DAY / 2,
  visitors: 18_240,
  views: 52_113,
}
const month = {
  project_name: 'Acme',
  from: now - 30 * DAY,
  until: now,
  services: [
    app,
    { ...app, id: 'svc_db', name: 'Shop DB', kind: 'database', uptime: null, checked_days: 0 },
  ].map((one, at) =>
    at ? { ...one, deploys: 0, failed_deploys: 0, visitors: null, views: null } : one,
  ),
  outages: [
    {
      service_name: 'Shop',
      rule: 'site.down',
      from: now - 9 * DAY,
      until: now - 9 * DAY + 480_000,
    },
  ],
  more_outages: 0,
}

test('a project in the last 30 days, on screen and on paper', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/month`)
  await expect(page.getByText('There is no project yet.')).toBeVisible()

  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  await page.route(/\/api\/v1\/projects(\?|$)/, (route) =>
    route.fulfill({
      json: {
        items: [
          { id: 'prj_1', team_id: me.teams[0].id, name: 'Acme', slug: 'acme', created_at: 0 },
        ],
        next: null,
      },
    }),
  )
  await page.route('**/api/v1/projects/prj_1/month', (route) => route.fulfill({ json: month }))
  await page.goto(`${podnest.url}/month`)
  await expect(page.getByText('There was 1 outage. 12 new versions went live')).toBeVisible()
  await expect(page.getByText('Shop did not answer for 8 min')).toBeVisible()
  const database = page.getByRole('row').filter({ hasText: 'Shop DB' })
  await expect(database).toContainText('Not measured')
  await expect(database).toContainText('Not counted')

  // Paper has no menu and no buttons.
  await page.emulateMedia({ media: 'print' })
  await expect(page.getByRole('complementary')).toBeHidden()
  await expect(page.getByRole('button', { name: 'Print' })).toBeHidden()
  await expect(page.getByLabel('Project')).toBeHidden()
  await expect(page.getByText('There was 1 outage.')).toBeVisible()
})
