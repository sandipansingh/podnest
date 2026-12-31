import { fileURLToPath } from 'node:url'
import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

// Invented data, sealed the way Dokploy does it.
const sample = fileURLToPath(
  new URL('../../crates/api/src/routes/imports/dokploy/sample.dokploy', import.meta.url),
)

const open = async (page: Page) => {
  await page.getByRole('link', { name: 'Import' }).click()
  await expect(page.getByRole('heading', { name: 'Import', exact: true })).toBeVisible()
}

test('a Dokploy export comes over and can be undone', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await open(page)
  await page.getByRole('link', { name: 'Dokploy', exact: true }).click()
  await page.getByLabel('Export file').setInputFiles(sample)
  await page.getByLabel('Passphrase').fill('wrong passphrase')
  await page.getByRole('button', { name: 'Show what comes over' }).click()
  await expect(page.getByLabel('Passphrase')).toHaveAttribute('aria-invalid', 'true')

  await page.getByLabel('Passphrase').fill('corner shop sample')
  await page.getByRole('button', { name: 'Show what comes over' }).click()
  await expect(page.getByText(/^This creates 1 project, .* from Dokploy/)).toBeVisible()
  await expect(page.getByRole('heading', { name: /^Comes over: / }).first()).toBeVisible()
  await expect(page.getByLabel('Passphrase')).toBeHidden()
  expect(await page.content()).not.toContain('invented-pass')

  // Going back keeps what was typed, and nothing was created.
  await page.getByRole('button', { name: 'Back' }).click()
  await expect(page.getByLabel('Passphrase')).toHaveValue('corner shop sample')
  await page.getByRole('button', { name: 'Show what comes over' }).click()

  await page.getByRole('button', { name: 'Import', exact: true }).last().click()
  await expect(page.getByRole('heading', { name: 'Import from Dokploy' })).toBeVisible()
  await expect(page.getByText(/^It created 1 project/)).toBeVisible()
  expect(await page.content()).not.toContain('invented-pass')

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('This import was undone.')).toBeVisible()
  await page.getByRole('link', { name: 'Projects' }).first().click()
  await expect(page.getByText('You have no projects yet.')).toBeVisible()
})

const item = (change: object) => ({
  kind: 'app',
  name: 'Web',
  project: 'Shop',
  environment: 'production',
  state: 'new',
  address: 'web',
  env_vars: ['BASE_URL'],
  notes: [],
  ...change,
})

const items = [
  item({ kind: 'project', name: 'Shop', environment: null, address: null, env_vars: [] }),
  item({ notes: ['Here Railpack builds it.', 'The env var KEY is locked. Add it here by hand.'] }),
  item({ kind: 'compose', name: 'Stats', state: 'left_out', notes: ['Not built yet.'] }),
]

/** Plays Coolify's part, because Podnest never connects to its own machine. */
test('Coolify is read first, and what is missing is listed', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const asked: { plan: boolean; body: unknown }[] = []
  let answer: () => Promise<{ status: number; json: object }>
  await page.route(/\/api\/v1\/imports\/coolify/, async (route) => {
    const plan = new URL(route.request().url()).searchParams.get('plan') === 'true'
    asked.push({ plan, body: route.request().postDataJSON() })
    // Fails if the page has stopped waiting.
    await route.fulfill(await answer()).catch(() => undefined)
  })
  await open(page)
  await page.getByLabel('Address of Coolify').fill('http://coolify.example.com')
  await expect(page.getByText('others on the way can read the token')).toBeVisible()
  await page.getByLabel('Address of Coolify').fill('https://coolify.example.com')
  await expect(page.getByLabel('API token')).toHaveAttribute('type', 'password')
  await page.getByLabel('API token').fill('1|invented')
  await page.getByLabel('Only these projects').fill('Shop\n')
  const show = page.getByRole('button', { name: 'Show what comes over' })

  // It can be stopped while Coolify is slow.
  answer = () => new Promise(() => {})
  await show.click()
  await expect(page.getByText('can take up to 3 minutes')).toBeVisible()
  await page.getByRole('button', { name: 'Stop' }).click()
  await expect(show).toBeEnabled()

  const error = { code: 'invalid', field: 'token', message: 'Coolify refused the token.' }
  answer = async () => ({ status: 400, json: { error } })
  await show.click()
  await expect(page.getByText('Coolify refused the token.')).toHaveCount(1)

  const change = { before: null, after: { from: 'Coolify', items }, warnings: ['Data stays.'] }
  answer = async () => ({ status: 200, json: { plan_id: null, change } })
  await show.click()
  await expect(page.getByText('This creates 1 project and 1 app from Coolify.')).toBeVisible()
  const part = (name: string) => page.getByRole('region', { name })
  await expect(part('You have to do this by hand')).toContainText('KEY is locked')
  await expect(part('Comes over: Shop, production')).toContainText('Here Railpack builds it.')
  await expect(part('Comes over: Shop, production')).not.toContainText('KEY')
  await expect(part('Does not come over')).toContainText('Not built yet.')
  await expect(part('Good to know')).toContainText('Data stays.')
  expect(asked.every(({ plan }) => plan)).toBe(true)

  // The button is on top and again below the list, and a refusal is never out of sight.
  const start = page.getByRole('button', { name: 'Import', exact: true })
  await expect(start).toHaveCount(2)
  answer = async () => ({ status: 409, json: { error: { code: 'conflict', message: 'Not now.' } } })
  await start.last().click()
  await expect(page.getByText('Not now.')).toBeInViewport()

  // An answer without an ID waits for somebody else.
  answer = async () => ({ status: 202, json: { plan_id: 'pln_1', change } })
  await start.first().click()
  await expect(page.getByRole('link', { name: 'Open the approval' })).toHaveAttribute(
    'href',
    '/approvals/pln_1',
  )
  const last = asked.at(-1)
  expect(last?.plan).toBe(false)
  expect(last?.body).toMatchObject({ url: 'https://coolify.example.com', projects: ['Shop'] })
  const saved = await page.evaluate(() => JSON.stringify([{ ...localStorage }, location.href]))
  expect(saved).not.toContain('invented')
})

test('the page fits on a phone', async ({ page, podnest }) => {
  await page.setViewportSize({ width: 360, height: 740 })
  await setUp(page, podnest)
  const long = item({
    name: 'x'.repeat(200),
    env_vars: ['Y'.repeat(200)],
    notes: ['z'.repeat(300)],
  })
  await page.route(/\/api\/v1\/imports\/imp_1$/, (route) =>
    route.fulfill({ json: { id: 'imp_1', state: 'done', from: 'Coolify', items: [long] } }),
  )
  await page.goto(`${podnest.url}/import/imp_1`)
  await expect(page.getByText('It created 1 app.')).toBeVisible()
  const wide = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(wide).toBeLessThanOrEqual(360)
})
