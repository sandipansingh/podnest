import type { Browser, Page } from '@playwright/test'
import { expect, type Podnest, setUp, test } from './podnest.ts'

/**
 * The project "Shop" with the environment "Staging" and an app in each, a second server, and Bob,
 * who is an Admin only for Staging. Gives Bob's page.
 */
async function start(page: Page, podnest: Podnest, browser: Browser) {
  await setUp(page, podnest)
  const send = async (by: Page, path: string, data: unknown) => {
    const answer = await by.request.post(`${podnest.url}/api/v1${path}`, {
      data,
      headers: { Origin: podnest.url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return answer.json()
  }
  const get = async (path: string) =>
    (await page.request.get(`${podnest.url}/api/v1${path}`)).json()
  const team_id = (await get('/me')).teams[0].id
  const project = (await send(page, '/projects', { team_id, name: 'Shop' })).id
  const production = (await get(`/environments?project_id=${project}`)).items[0].id
  const staging = (await send(page, '/environments', { project_id: project, name: 'Staging' })).id
  const app = (environment_id: string, name: string) =>
    send(page, '/services', { environment_id, name, kind: 'app' })
  await app(production, 'Hidden')
  await app(staging, 'Web')
  await send(page, '/servers', { name: 'Paris', host: '192.0.2.1' })
  const invite = await send(page, '/invites', {
    team_id,
    email: 'bob@example.com',
    role_id: 'role_admin',
    project_id: project,
    environment_id: staging,
  })
  const bob = await (await browser.newContext()).newPage()
  await bob.goto(podnest.url + invite.url)
  await bob.getByLabel('Your name').fill('Bob')
  await bob.getByLabel('Password').fill('another long password')
  await bob.getByRole('button', { name: 'Create account and join' }).click()
  await expect(bob.getByRole('heading', { name: 'Projects' })).toBeVisible()
  return { bob, project }
}

test('a role for one environment opens its project and nothing else of it', async ({
  page,
  podnest,
  browser,
}) => {
  const { bob } = await start(page, podnest, browser)
  await bob.getByRole('link', { name: 'Shop' }).click()
  await expect(bob.getByRole('heading', { name: 'Shop', level: 1 })).toBeVisible()
  const main = bob.getByRole('main')
  await expect(main.getByText('Web', { exact: true }).first()).toBeVisible()
  await expect(main.getByText('1 app, 0 databases')).toBeVisible()
  await expect(main.getByText('Hidden')).toHaveCount(0)
  await expect(main.getByText('Production', { exact: false })).toHaveCount(0)
  await expect(bob.getByRole('link', { name: 'New environment' })).toHaveCount(0)
  // What is for the whole project would only fail, so it is not there.
  await bob.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name: 'Settings' }).click()
  await expect(main.getByText('Each has its own apps, databases and env vars.')).toBeVisible()
  await expect(main.getByRole('button', { name: /Export|Rename|Delete|Save/ })).toHaveCount(0)
})

test('someone in one project chooses a server, and reads why there is no connection', async ({
  page,
  podnest,
  browser,
}) => {
  const { bob, project } = await start(page, podnest, browser)
  await bob.goto(`${podnest.url}/projects/${project}/new-app`)
  const server = bob.getByLabel('Server', { exact: true })
  await expect(server.getByRole('option')).toHaveText(['This server', 'Paris (not checked)'])
  await expect(bob.getByText('An Owner can choose the repository for you.')).toBeVisible()
  await bob.getByRole('radio', { name: /Docker image/ }).check({ force: true })
  await expect(bob.getByText('An Owner can choose one for you.')).toBeVisible()
})
