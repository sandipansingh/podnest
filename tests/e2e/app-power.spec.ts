import type { Page } from '@playwright/test'
import { expect, type Podnest, setUp, test } from './podnest.ts'

type Deploy = {
  id: string
  service_id: string
  number: number
  state: string
  live: boolean
  trigger: string
  created_at: number
  [field: string]: unknown
}

/** Calls the real API as the person who is signed in. */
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

/** An app that is saved on the real server. */
async function addApp(page: Page, podnest: Podnest): Promise<string> {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', {
    team_id: me.teams[0].id,
    name: 'Shop',
  })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const service = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
    source: {
      kind: 'git',
      repo: 'https://example.com/shop.git',
      branch: 'main',
    },
  })
  return service.id
}

/** Plays the part of `engine`, which these tests do not run: deploys that got further. */
async function standIn(page: Page, deploys: Deploy[]) {
  await page.route(/\/api\/v1\/deploys(\?.*)?$/, (route) => {
    const service = new URL(route.request().url()).searchParams.get('service_id')
    const items = deploys.filter((deploy) => !service || deploy.service_id === service)
    return route.fulfill({ json: { items, next: null } })
  })
  await page.route(/\/api\/v1\/deploys\/[^/]+$/, (route) => {
    const deploy = deploys.find(({ id }) => route.request().url().endsWith(id))
    return route.fulfill({ json: deploy })
  })
  // The real app, with the live one of these deploys.
  await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
    const response = await route.fetch()
    const live = deploys.find((deploy) => deploy.live)
    const json = {
      ...(await response.json()),
      live_deploy_id: live?.id ?? null,
    }
    return route.fulfill({ response, json })
  })
}

const deploy = (service_id: string, number: number, change: Partial<Deploy> = {}): Deploy => ({
  id: `dep_${number}`,
  service_id,
  number,
  state: 'ready',
  live: false,
  trigger: 'push',
  commit_sha: 'a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0',
  commit_message: `Change ${number}`,
  branch: 'main',
  created_at: Date.now() - 600_000,
  started_at: Date.now() - 590_000,
  ready_at: Date.now() - 548_000,
  ...change,
})

test('an app is restarted, stopped and started', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  await standIn(page, [deploy(app, 1, { live: true })])
  let stopped = false
  await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
    const response = await route.fetch()
    const json = { ...(await response.json()), live_deploy_id: 'dep_1', stopped }
    return route.fulfill({ response, json })
  })
  const asked: string[] = []
  await page.route(/\/services\/[^/]+\/(stop|start|restart)$/, (route) => {
    const what = route.request().url().split('/').at(-1)!
    asked.push(what)
    if (what !== 'restart') stopped = what === 'stop'
    return route.fulfill({ json: { id: app, audit_event_id: 'evt_1' } })
  })
  const { project_id } = await call(page, 'GET', `/services/${app}`)
  await page.goto(`${podnest.url}/projects/${project_id}/apps/${app}`)
  const question = page.getByRole('dialog')

  await page.getByRole('button', { name: 'Restart' }).click()
  await question.getByRole('button', { name: 'Restart' }).click()
  await expect(question).toHaveCount(0)

  await page.getByRole('button', { name: 'Stop' }).click()
  await question.getByRole('button', { name: 'Cancel' }).click()
  expect(asked).toEqual(['restart'])
  // On a phone the buttons are only icons.
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Stop' }).click()
  await question.getByRole('button', { name: 'Stop' }).click()
  await expect(page.getByText('my-shop was stopped.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Restart' })).toHaveCount(0)

  await page.getByRole('button', { name: 'Start', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Restart' })).toBeVisible()
  expect(asked).toEqual(['restart', 'stop', 'start'])
})
