import { expect, setUp, test } from './podnest.ts'

const add = 'https://github.com/acme/web/new/main?filename=podnest.yml'

test('a small server lets GitHub build, and shows the file it needs', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  // GitHub itself cannot take part in a test, so what needs it is a stand-in.
  const connection = {
    id: 'con_1',
    team_id: me.teams[0].id,
    kind: 'git',
    provider: 'github',
    name: 'GitHub acme',
    status: 'unchecked',
    settings: [],
  }
  const source = { kind: 'github', repo: 'acme/web', connection_id: 'con_1', root_dir: '' }
  let sent: { settings: { build_on?: string } } | undefined
  await page.route('**/api/v1/connections?*', (route) =>
    route.fulfill({ json: { items: [connection], next: null } }),
  )
  await page.route('**/api/v1/connections/con_1/*', (route) =>
    route.fulfill({ json: { items: [], next: null } }),
  )
  await page.route('**/api/v1/git/build-place', (route) =>
    route.fulfill({ json: { build_on: 'github' } }),
  )
  await page.route('**/api/v1/services', async (route) => {
    if (route.request().method() !== 'POST') return route.fallback()
    sent = route.request().postDataJSON()
    // The server does not know the connection.
    const postData = { ...sent, source: { kind: 'git', repo: 'https://github.com/acme/web' } }
    return route.continue({ postData })
  })
  await page.route(/\/api\/v1\/services\/svc_[a-z0-9]+$/, async (route) => {
    const answer = await route.fetch()
    return route.fulfill({ response: answer, json: { ...(await answer.json()), source } })
  })
  await page.route('**/github-workflow', (route) =>
    route.fulfill({
      json: { path: '.github/workflows/podnest.yml', content: 'name: Podnest', add_url: add },
    }),
  )

  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await page.getByRole('link', { name: 'New app' }).first().click()
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await expect(page.getByLabel('Where to build')).toBeHidden()
  await page.getByLabel('Read it with').selectOption('GitHub acme')
  await page.getByLabel('Repository', { exact: true }).fill('acme/web')
  await expect(page.getByLabel('Where to build')).toHaveValue('github')
  await expect(page.getByText('limits the free build minutes')).toBeVisible()
  await expect(page.getByText('GitHub needs a small file')).toBeVisible()
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
  expect(sent?.settings.build_on).toBe('github')

  const parts = page.getByRole('navigation', { name: 'Parts' })
  await parts.getByRole('link', { name: 'Settings' }).click()
  await expect(page.getByLabel('Where to build')).toHaveValue('github')
  await expect(page.getByRole('link', { name: 'Add the file on GitHub' })).toHaveAttribute(
    'href',
    add,
  )
  await page.getByText('Show the file').click()
  await expect(page.getByLabel('Content of the file')).toHaveValue('name: Podnest')
  await page.getByLabel('Where to build').selectOption('server')
  await expect(page.getByRole('link', { name: 'Add the file on GitHub' })).toBeHidden()
})
