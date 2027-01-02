import { expect, setUp, test } from './podnest.ts'

// These tests have no engine, so nothing can be backed up. A stand-in answers as
// `crates/api/src/routes/at_risk` does.

const HOUR = 3_600_000
const copy = (hours: number) => ({
  backup_id: `bkp_${hours}`,
  made_at: Date.now() - hours * HOUR,
  checked: true,
  store_name: 'Offsite',
  store_fails: false,
  left_out: [] as string[],
})
const one = {
  id: 'svc_db',
  name: 'shop-db',
  kind: 'database',
  project_id: 'prj_1',
  project_name: 'Shop',
  environment_name: 'Production',
  safe: null as ReturnType<typeof copy> | null,
  same_server: null as ReturnType<typeof copy> | null,
  planned: false,
  parts: [] as unknown[],
  folders: [] as string[],
}

test('shows what is gone if a server is lost, the worst first', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.route('**/api/v1/at-risk', (route) =>
    route.fulfill({
      json: {
        services: [
          { ...one, same_server: copy(5) },
          {
            ...one,
            id: 'svc_old',
            name: 'blog-db',
            safe: copy(24 * 40),
            planned: false,
          },
          {
            ...one,
            id: 'svc_ok',
            name: 'team-db',
            safe: copy(3),
            planned: true,
          },
        ],
        without_data: 2,
      },
    }),
  )
  await page.goto(`${podnest.url}/backups`)
  await page.getByRole('link', { name: 'What you would lose' }).click()
  await expect(page.getByText('1 of 3 could lose everything.')).toBeVisible()
  const rows = page.getByRole('row')
  await expect(rows.nth(1)).toContainText('Its backups are on the same server.')
  await expect(rows.nth(2)).toContainText('Gets old')
  await expect(rows.nth(3)).toContainText('the copy in Offsite')
  await expect(page.getByText('2 other apps have no data of their own.')).toBeVisible()
  await page.getByRole('link', { name: 'shop-db' }).click()
  await expect(page).toHaveURL(/\/databases\/svc_db\/backups$/)
})

test('a new Podnest has nothing to lose', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/at-risk`)
  await expect(page.getByText('Nothing here has data of its own.')).toBeVisible()
})
