import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** GitHub itself cannot take part in a test, so its side and the routes that ask it are stand-ins. */
async function standIn(page: Page, url: string) {
  const me = await (await page.request.get(`${url}/api/v1/me`)).json()
  const connection = {
    id: 'con_1',
    team_id: me.teams[0].id,
    kind: 'git',
    provider: 'github',
    name: 'GitHub acme',
    status: 'unchecked',
    settings: [
      { name: 'install_url', secret: false, value: 'https://github.com/apps/p/installations/new' },
    ],
  }
  const seen = { finished: [] as unknown[], manifest: '', organization: '' }
  let connected = false
  await page.route('**/api/v1/git/github/new?*', (route) => {
    const query = new URL(route.request().url()).searchParams
    seen.organization = query.get('organization') ?? ''
    const action = 'https://github.com/settings/apps/new?state=sealed'
    return route.fulfill({ json: { action, manifest: '{"name":"Podnest"}' } })
  })
  await page.route('https://github.com/settings/apps/new?*', (route) => {
    seen.manifest = new URLSearchParams(route.request().postData() ?? '').get('manifest') ?? ''
    const location = `${url}/connect/github?code=abc&state=sealed`
    return route.fulfill({
      contentType: 'text/html',
      body: `<a href="${location}">Create GitHub App</a>`,
    })
  })
  await page.route('https://github.com/apps/p/installations/new', (route) =>
    route.fulfill({
      contentType: 'text/html',
      body: `<a href="${url}/connect/github?installation_id=7&setup_action=install">Install</a>`,
    }),
  )
  await page.route('**/api/v1/git/github/finish', (route) => {
    seen.finished.push(route.request().postDataJSON())
    connected = true
    return route.fulfill({ json: { id: 'con_1', audit_event_id: 'aud_1' } })
  })
  await page.route('**/api/v1/connections?*', (route) =>
    route.fulfill({ json: { items: connected ? [connection] : [], next: null } }),
  )
  await page.route('**/api/v1/connections/con_1', (route) => route.fulfill({ json: connection }))
  await page.route('**/api/v1/connections/con_1/repos', (route) =>
    route.fulfill({ json: { items: [{ name: 'acme/web', default_branch: 'main' }], next: null } }),
  )
  await page.route('**/api/v1/connections/con_1/branches?repo=acme%2Fweb', (route) =>
    route.fulfill({ json: { items: [{ name: 'next', commit_sha: 'a1b2c3d' }], next: null } }),
  )
  return seen
}

test('GitHub is connected on the way to a new app', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name').fill('My Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  const seen = await standIn(page, podnest.url)

  await page.getByRole('link', { name: 'New app' }).click()
  await page.getByRole('link', { name: 'Connect GitHub' }).click()
  await page.getByLabel('GitHub organization').fill('acme')
  await page.getByRole('button', { name: 'Continue on GitHub' }).click()

  await page.getByRole('link', { name: 'Create GitHub App' }).click()
  await page.getByRole('link', { name: 'Choose repositories on GitHub' }).click()
  await page.getByRole('link', { name: 'Install' }).click()

  // Back at the form where it began, with the new connection chosen.
  await expect(page.getByRole('heading', { name: 'New app' })).toBeVisible()
  await expect(page.getByLabel('Read it with')).toHaveValue('con_1')
  expect(seen).toEqual({
    finished: [{ code: 'abc', state: 'sealed' }],
    manifest: '{"name":"Podnest"}',
    organization: 'acme',
  })

  await expect(page.getByText('Name private Git submodules under More settings.')).toBeVisible()
  await page.getByLabel('Repository', { exact: true }).fill('acme/web')
  await page.getByText('More settings', { exact: true }).click()
  await page.getByRole('combobox', { name: 'Branch' }).click()
  await expect(page.getByRole('listbox').getByRole('option')).toHaveText(['next'])
  await page.keyboard.press('Escape')
  await expect(page.getByLabel('Private submodules from GitHub acme')).toBeVisible()
})

test('an old or strange link to the GitHub page says what to do', async ({ page, podnest }) => {
  await setUp(page, podnest)
  // The real server refuses this state, because it did not make it.
  await page.goto(`${podnest.url}/connect/github?code=abc&state=made-up`)
  await expect(page.getByRole('alert')).toContainText('Please try again')
  await expect(page.getByRole('link', { name: 'Start again' })).toBeVisible()
  await page.goto(`${podnest.url}/connect/github`)
  await expect(page.getByRole('link', { name: 'Start again' })).toBeVisible()
})
