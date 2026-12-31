import type { Page, Route } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const SERVER = '203.0.113.7'

type Now = {
  dashboard_domain: string
  apps_domain: string
  change: object | null
  away?: boolean
  works: boolean
  asked: unknown[]
}

/** engine and the server's scripts do the work, so here their answers are made up. */
async function fakeServer(page: Page): Promise<Now> {
  const now: Now = {
    dashboard_domain: `podnest.${SERVER}.sslip.io`,
    apps_domain: `apps.${SERVER}.sslip.io`,
    change: null,
    works: false,
    asked: [],
  }
  await page.route('**/api/v1/system/domains', (route: Route) => {
    if (now.away) return route.abort()
    if (route.request().method() === 'GET') {
      const { dashboard_domain, apps_domain, change } = now
      return route.fulfill({ json: { dashboard_domain, apps_domain, change } })
    }
    now.asked.push(route.request().postDataJSON())
    return route.fulfill({ json: { id: 'job_1', audit_event_id: 'aud_1' } })
  })
  await page.route('**/api/v1/system/domains?plan=true', (route) =>
    route.fulfill({
      json: {
        plan_id: null,
        change: {
          before: {},
          after: {},
          warnings: ['GitHub still sends pushes to the old address.'],
        },
      },
    }),
  )
  await page.route('**/api/v1/system/domains/check?*', (route) => {
    const wanted = new URL(route.request().url()).searchParams
    const name = (name: string) => ({
      name,
      kind: 'A',
      value: SERVER,
      ok: now.works,
      problem: now.works ? null : `${name} has no DNS record yet.`,
    })
    return route.fulfill({
      json: [name(wanted.get('dashboard_domain')!), name(`*.${wanted.get('apps_domain')}`)],
    })
  })
  return now
}

test('Podnest moves to a domain of its own', async ({ page, podnest }) => {
  const now = await fakeServer(page)
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings`)
  await page.getByRole('link', { name: 'Change domains' }).click()
  await expect(page.getByLabel('Dashboard')).toHaveValue('')
  await expect(page.getByRole('button', { name: 'Move Podnest' })).toBeDisabled()

  await page.getByLabel('Dashboard').fill('https://panel.example.net/')
  await expect(page.getByLabel('Apps')).toHaveValue('apps.example.net')
  await page.getByRole('button', { name: 'Check domains' }).click()
  const records = page.getByRole('table', { name: 'DNS records' })
  await expect(records.getByText(SERVER)).toHaveCount(2)
  await expect(page.getByText('*.apps.example.net has no DNS record yet.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Move Podnest' })).toBeDisabled()

  // The page looks again by itself.
  now.works = true
  await expect(page.getByText('Both names lead to this server.')).toBeVisible({ timeout: 15_000 })
  await page.getByRole('button', { name: 'Move Podnest' }).click()
  const question = page.getByRole('dialog', { name: 'Move Podnest to panel.example.net?' })
  await expect(question.getByText('GitHub still sends pushes')).toBeVisible()
  await question.getByRole('button', { name: 'Move Podnest' }).click()
  await expect(question).toBeHidden()
  expect(now.asked).toEqual([
    { dashboard_domain: 'panel.example.net', apps_domain: 'apps.example.net' },
  ])
  await expect(page.getByText('Moving.')).toBeVisible()

  // This address stops, and the new one answers.
  now.change = { state: 'running', tried: 'panel.example.net', message: 'Getting them.', at: 1000 }
  await expect(page.getByText('Getting them.')).toBeVisible()
  now.away = true
  await page.waitForTimeout(3500)
  await expect(page.getByText('Moving.')).toBeVisible()
  await expect(page.getByText('This address has stopped.')).toBeVisible({ timeout: 20_000 })
  await expect(page.getByRole('link', { name: 'Open panel.example.net' })).toHaveAttribute(
    'href',
    'https://panel.example.net',
  )

  // The new one did not answer after all, so the server went back.
  now.away = false
  now.change = { state: 'failed', tried: 'panel.example.net', message: 'It is back.', at: 2000 }
  await expect(page.getByRole('alert')).toHaveText('The domains were not changed. It is back.')
  await expect(page.getByText('This address has stopped.')).toBeHidden()
})

test('a move that failed says why, and wrong domains are named', async ({ page, podnest }) => {
  const now = await fakeServer(page)
  now.change = {
    state: 'failed',
    tried: 'panel.example.net',
    message: 'No certificate for: panel.example.net.',
    at: 1000,
  }
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings/domains`)
  await expect(page.getByRole('alert')).toHaveText(
    'The domains were not changed. No certificate for: panel.example.net.',
  )
  await page.getByLabel('Dashboard').fill('panel')
  await page.getByLabel('Apps').fill('apps.example.net')
  await page.getByRole('button', { name: 'Check domains' }).click()
  await expect(page.getByText('This is not a domain.')).toBeVisible()
})

test('a Podnest without domains has nothing to move', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings/domains`)
  await expect(page.getByText('None yet')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Check domains' })).toBeHidden()
})
