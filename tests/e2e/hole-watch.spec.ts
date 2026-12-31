import type { Page } from '@playwright/test'
import { expect, openSettings, setUp, test } from './podnest.ts'

const HOUR = 3_600_000
const app = {
  service_id: 'svc_shop',
  name: 'Shop',
  kind: 'app',
  project_id: 'prj_1',
  project: 'Acme',
  environment: 'Production',
  at: Date.now() - 5 * HOUR,
  known: true,
  critical: 2,
  high: 5,
  medium: 11,
  other: 6,
  fixable: 9,
  problem: null,
}
const clean = {
  ...app,
  service_id: 'svc_db',
  name: 'Shop DB',
  kind: 'database',
  ...{ critical: 0, high: 0, medium: 0, other: 0, fixable: 0 },
}
const apps = [
  app,
  {
    ...clean,
    service_id: 'svc_blog',
    name: 'Blog of the marketing team',
    kind: 'app',
    high: 3,
    fixable: 3,
  },
  { ...clean, service_id: 'svc_worker', name: 'Worker', kind: 'app', medium: 4, fixable: 1 },
  { ...clean, service_id: 'svc_go', name: 'Status bot', kind: 'app', known: false },
  {
    ...clean,
    service_id: 'svc_old',
    name: 'Old tool',
    kind: 'app',
    problem: 'The scanner could not read the image of this app.',
  },
  clean,
]
const worst = [
  {
    severity: 'critical',
    id: 'CVE-2026-1234',
    program: 'openssl',
    version: '3.0.11-1~deb12u2',
    fixed_in: '3.0.15-1~deb12u1',
  },
  {
    severity: 'critical',
    id: 'CVE-2026-2211',
    program: 'Django',
    version: '4.2.1',
    fixed_in: '4.2.16, 5.0.9',
  },
  { severity: 'high', id: 'CVE-2026-0420', program: 'curl', version: '7.88.1', fixed_in: null },
]

/** What an engine would have found. Nothing here has one. */
async function found(page: Page) {
  await page.route(/\/api\/v1\/hole-watch$/, async (route) => {
    const answer = await route.fetch()
    const json = await answer.json()
    const servers = json.servers.map((server: object) => ({
      ...server,
      working: false,
      checked_at: Date.now() - 5 * HOUR,
    }))
    return route.fulfill({ json: { ...json, servers, apps } })
  })
  await page.route(/\/api\/v1\/services\/svc_shop\/holes$/, (route) =>
    route.fulfill({ json: { ...app, worst } }),
  )
}

test('the owner switches the nightly check on, and off with a way back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await openSettings(page, 'Security holes')
  const servers = page.getByRole('list', { name: 'Nightly check' })
  await expect(servers).toContainText('Its apps are not checked.')
  await servers.getByRole('button', { name: /^Switch the check/ }).click()
  const form = page.getByRole('dialog')
  await expect(form).toContainText('5 GB of free disk')
  await form.getByLabel('Time zone').fill('Mars')
  await form.getByRole('button', { name: 'Switch it on' }).click()
  await expect(form).toContainText('This time zone is not known')
  await form.getByLabel('Time zone').fill('Asia/Kolkata')
  await form.getByLabel('At', { exact: true }).selectOption('04:00')
  await form.getByRole('button', { name: 'Switch it on' }).click()
  await expect(form).toBeHidden()
  await expect(servers).toContainText('Every day at 04:00 (Asia/Kolkata)')
  // The first check waits for an engine.
  await expect(servers).toContainText('Checking')
  await expect(servers.getByRole('button', { name: /^Check .* now$/ })).toBeDisabled()
  await expect(page.getByText('Nothing was checked yet')).toBeVisible()

  await servers.getByRole('button', { name: /off$/ }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch it off' }).click()
  await expect(servers).toContainText('Its apps are not checked.')
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(servers).toContainText('Every day at 04:00 (Asia/Kolkata)')
})

test('shows the holes of each app, and how to close them', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openSettings(page, 'Security holes')
  const servers = page.getByRole('list', { name: 'Nightly check' })
  await servers.getByRole('button', { name: /^Switch the check/ }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch it on' }).click()
  await expect(servers).toContainText('Every day at 03:00')
  await found(page)
  await page.reload()

  const table = page.getByRole('table', { name: 'Apps and databases' })
  await expect(table.getByRole('row', { name: /^Shop Acme/ })).toContainText('2 critical')
  await expect(table.getByRole('row', { name: /^Status bot/ })).toContainText('Cannot tell')
  await expect(table.getByRole('row', { name: /^Old tool/ })).toContainText('Not checked')
  await table.getByRole('link', { name: 'Shop', exact: true }).click()
  await expect(page).toHaveURL(/\/security-holes\/svc_shop$/)
  const panel = page.getByRole('region', { name: 'Shop', exact: true })
  await expect(panel).toContainText('deploy again')
  await expect(panel.getByRole('row', { name: /CVE-2026-1234/ })).toContainText('3.0.15-1~deb12u1')
  await expect(panel.getByRole('row', { name: /CVE-2026-0420/ })).toContainText('No fix yet')
  await expect(panel).toContainText('These are the 3 worst of 24.')
  await expect(panel.getByRole('link', { name: 'Open the app' })).toHaveAttribute(
    'href',
    '/projects/prj_1/apps/svc_shop',
  )
  await page.keyboard.press('Escape')
  await expect(page).toHaveURL(/\/security-holes$/)
})
