import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** An app made through the real API. */
async function openJobs(page: Page, url: string) {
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
  const project = await post('/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await get(`/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  const app = await post('/services', { environment_id, kind: 'app', name: 'Web' })
  await page.goto(`${url}/projects/${project.id}/apps/${app.id}/scheduled-jobs`)
}

test('a command needs an app that is live', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openJobs(page, podnest.url)
  await expect(page.getByText('No command ran in a copy of this app yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Run a command' }).click()
  await page.getByRole('textbox', { name: 'Command' }).fill('npm run migrate')
  await page.getByRole('button', { name: 'Run command' }).click()
  await expect(page.getByRole('alert')).toContainText('No version of this app is live yet.')
  await page.getByRole('button', { name: 'Cancel' }).click()
  await expect(page.getByRole('button', { name: 'Run a command' })).toBeVisible()
})

test('a command shows what it writes, and a person stops it', async ({ page, podnest }) => {
  await setUp(page, podnest)
  // Only `engine` can run a command, so its part is played here.
  const run = {
    id: 'cmd_1',
    command: 'npm run migrate',
    limit_minutes: 5,
    state: 'running',
    version: 4,
    created_at: Date.now(),
    started_at: 1_800_000_000_000,
    finished_at: null as number | null,
    exit_code: null,
    message: null,
    output: null as string | null,
  }
  let runs: (typeof run)[] = []
  let sent: unknown
  await page.route('**/api/v1/services/*/commands**', async (route) => {
    const request = route.request()
    if (request.method() === 'POST') {
      sent = request.postDataJSON()
      runs = [run]
      return route.fulfill({ json: { id: run.id, audit_event_id: 'evt_1' } })
    }
    return route.fulfill({ json: { items: runs, next: null } })
  })
  await page.route('**/api/v1/services/*/commands/cmd_1', (route) => route.fulfill({ json: run }))
  await page.route('**/api/v1/services/*/commands/cmd_1/stop**', (route) => {
    Object.assign(run, { state: 'stopped', finished_at: 1_800_000_065_000 })
    return route.fulfill({ json: { id: run.id, audit_event_id: 'evt_2' } })
  })

  await openJobs(page, podnest.url)
  await page.getByRole('button', { name: 'Run a command' }).click()
  await page.getByRole('textbox', { name: 'Command' }).fill('npm run migrate')
  await page.getByLabel('Stop it after (minutes)').fill('5')
  await page.getByRole('button', { name: 'Run command' }).click()
  const list = page.getByRole('list', { name: 'Commands that ran once' })
  await expect(list.getByText('Running')).toBeVisible()
  expect(sent).toEqual({ command: 'npm run migrate', limit_minutes: 5 })

  // Its output opens by itself and grows.
  await expect(list.getByText('It has written nothing yet.')).toBeVisible()
  run.output = 'adding table <b>orders</b>'
  await expect(list.getByRole('log')).toHaveText('adding table <b>orders</b>')
  run.output += '\nmoving rows'
  await expect(list.getByRole('log')).toContainText('moving rows')

  await list.getByRole('button', { name: 'Stop npm run migrate' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Stop command' }).click()
  await expect(list.getByText('Stopped')).toBeVisible()
  await expect(list.getByText('Deploy 4 · 1 min 5 s')).toBeVisible()
  await expect(list.getByRole('button', { name: 'Stop npm run migrate' })).toHaveCount(0)
  await list.getByRole('button', { name: 'Output of npm run migrate' }).click()
  await expect(list.getByRole('log')).toHaveCount(0)
})
