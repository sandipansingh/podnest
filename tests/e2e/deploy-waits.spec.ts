import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const COMMIT = 'a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0'

const call = (page: Page, method: string, path: string, body?: object) =>
  page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        ...(body && { body: JSON.stringify(body) }),
      })
      if (!answer.ok) throw new Error(`${method} ${path}: ${await answer.text()}`)
      return answer.json()
    },
    [method, path, body] as const,
  )

test('an app waits for its tests, and shows what holds a version back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const app = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
    source: { kind: 'github', repo: 'acme/shop', branch: 'main' },
  })

  // There is no GitHub here, so a stand-in says that the app comes from one.
  await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
    const response = await route.fetch()
    const json = await response.json()
    if (json.source) json.source.connection_id = 'con_1'
    return route.fulfill({ response, json })
  })
  let wait: Record<string, unknown> = {
    possible: true,
    on: false,
    without_tests: false,
    held: null,
  }
  const sent: unknown[] = []
  await page.route(/\/services\/[^/]+\/deploy-wait/, async (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: wait })
    const wanted = route.request().postDataJSON()
    if (route.request().url().includes('plan=true')) {
      const warnings = wanted.on
        ? []
        : ['The version a1b2c3d waits for its tests and is deployed now.']
      return route.fulfill({ json: { plan_id: null, change: { before: {}, after: {}, warnings } } })
    }
    sent.push(wanted)
    wait = { ...wait, ...wanted }
    return route.fulfill({ json: { ...wanted, audit_event_id: 'aud_1' } })
  })

  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/settings`)
  const tests = page.getByRole('region', { name: 'Tests' })
  await expect(tests.getByRole('button', { name: 'Save' })).toBeDisabled()
  await tests.getByLabel('Deploy a push only after its tests passed').check()
  await tests.getByLabel('Also deploy versions without any test').check()
  await tests.getByRole('button', { name: 'Save' }).click()
  await expect.poll(() => sent).toEqual([{ on: true, without_tests: true }])

  const held = {
    commit: COMMIT,
    message: 'Fix the cart when it is empty',
    since: Date.now(),
    state: 'running',
    tests: [{ name: 'unit tests', url: 'https://github.com/acme/shop/runs/1' }],
    problem: null,
    until: Date.now() + 7_200_000,
  }
  wait = { ...wait, held }
  await page.getByRole('link', { name: 'Deploys', exact: true }).last().click()
  const version = page.getByRole('region', { name: 'The version that is not deployed yet' })
  await expect(version).toContainText('Waiting for its tests', { timeout: 10_000 })
  await expect(version).toContainText('a1b2c3d')

  wait = { ...wait, held: { ...held, state: 'failed' } }
  await expect(version).toContainText('Not deployed: a test failed', { timeout: 10_000 })
  await expect(version.getByRole('link', { name: 'unit tests' })).toBeVisible()
  const asked = page.waitForRequest(
    (request) => request.method() === 'POST' && request.url().endsWith('/deploys'),
  )
  await version.getByRole('button', { name: 'Deploy it anyway' }).click()
  expect((await asked).postDataJSON()).toEqual({ commit_sha: COMMIT })

  // Switching it off lets the version through, so it asks first.
  await page.getByRole('link', { name: 'Settings', exact: true }).last().click()
  await tests.getByLabel('Deploy a push only after its tests passed').uncheck()
  await tests.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('dialog')).toContainText('is deployed now')
  await page.getByRole('button', { name: 'Stop waiting' }).click()
  await expect.poll(() => sent.at(-1)).toEqual({ on: false, without_tests: false })
})
