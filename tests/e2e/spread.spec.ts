import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

type On = {
  server_id: string
  name: string
  own: boolean
  state: string | null
  problem?: string
}

const server = (id: string, name: string, more: object = {}) => ({
  id,
  name,
  kind: 'ssh',
  host: '192.0.2.1',
  status: 'online',
  roles: ['run'],
  builds_at_once: 1,
  ...more,
})

/** An app made through the real API. Its servers are made up, because there is no `engine` here. */
async function makeApp(page: Page, url: string) {
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${url}/api/v1${path}`, {
      data,
      headers: { Origin: url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(`${url}/api/v1${path}`)).json()
  const me = await get('/me')
  const project = await post('/projects', {
    team_id: me.teams[0].id,
    name: 'Online shop',
  })
  const environments = await get(`/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  const app = await post('/services', {
    environment_id,
    kind: 'app',
    name: 'Web',
  })

  const servers = [
    server('srv_local', 'This server', { kind: 'local', host: null }),
    server('srv_main', 'Mumbai'),
    server('srv_paris', 'Paris'),
    server('srv_oslo', 'Oslo'),
    server('srv_lost', 'Lost', { status: 'offline' }),
  ]
  let on: On[] = [{ server_id: 'srv_main', name: 'Mumbai', own: true, state: null }]
  const saved: string[][] = []
  await page.route('**/api/v1/servers?**', (route) =>
    route.fulfill({ json: { items: servers, next: null } }),
  )
  await page.route(`**/api/v1/services/${app.id}/servers**`, (route) => {
    const request = route.request()
    if (request.method() === 'GET') return route.fulfill({ json: { items: on } })
    const { server_ids } = request.postDataJSON() as { server_ids: string[] }
    if (new URL(request.url()).searchParams.get('plan') === 'true') {
      const change = {
        action: 'services.spread',
        risk: 'risky',
        summary: 'Runs Web on more servers.',
        warnings: ['Each copy has its own memory and files.'],
      }
      return route.fulfill({ json: { change } })
    }
    saved.push(server_ids)
    on = [
      ...on.filter(({ own }) => own),
      ...server_ids.map((id) => ({
        server_id: id,
        name: servers.find((one) => one.id === id)!.name,
        own: false,
        state: 'running',
      })),
    ]
    return route.fulfill({ json: { items: on, audit_event_id: 'evt_1' } })
  })
  return {
    path: `/projects/${project.id}/apps/${app.id}/servers`,
    saved,
    say: (next: On[]) => (on = next),
  }
}

test('an app gets one more server, and loses it again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  await page.goto(podnest.url + app.path)
  await expect(page.getByText('If Mumbai goes away, the app is offline.')).toBeVisible()
  await expect(page.getByRole('listitem').filter({ hasText: 'Main server' })).toContainText(
    'Online',
  )

  await page.getByRole('button', { name: 'Add server' }).click()
  const window = page.getByRole('dialog')
  // Not Podnest's own server, the main one, or one that does not answer.
  await expect(window.getByRole('option')).toHaveText(['Paris', 'Oslo'])
  await window.getByLabel('Server').selectOption('Oslo')
  await expect(window.getByText('Each copy has its own memory and files.')).toBeVisible()
  expect(app.saved).toEqual([])
  await window.getByRole('button', { name: 'Add server' }).click()
  await expect(page.getByRole('listitem').filter({ hasText: 'Oslo' })).toContainText('Running')
  await expect(page.getByText('Oslo was added.')).toBeVisible()

  await page.getByRole('button', { name: 'Remove Oslo' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Remove server' }).click()
  await expect(page.getByRole('listitem').filter({ hasText: 'Oslo' })).toBeHidden()
  await expect(page.getByRole('listitem').filter({ hasText: 'Mumbai' })).toBeVisible()
  expect(app.saved).toEqual([['srv_oslo'], []])
})

test('a server that went away says so, with the reason', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const problem = 'The server does not answer. Visitors go to the other servers.'
  app.say([
    { server_id: 'srv_main', name: 'Mumbai', own: true, state: null },
    {
      server_id: 'srv_paris',
      name: 'Paris',
      own: false,
      state: 'away',
      problem,
    },
  ])
  await page.goto(podnest.url + app.path)
  const row = page.getByRole('listitem').filter({ hasText: 'Paris' })
  await expect(row).toContainText('Away')
  await expect(row).toContainText(problem)
})
