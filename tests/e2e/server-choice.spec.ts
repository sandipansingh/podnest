import type { Page } from '@playwright/test'
import { expect, type Podnest, setUp, test } from './podnest.ts'

const label = 'Server'

/**
 * A project, and a second server that is saved on the real server. Nobody can check it here, so
 * only its state is made up.
 */
async function start(page: Page, podnest: Podnest, second = true) {
  await setUp(page, podnest)
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${podnest.url}/api/v1${path}`, {
      data,
      headers: { Origin: podnest.url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const project = await post('/projects', {
    team_id: me.teams[0].id,
    name: 'Shop',
  })
  if (!second) return { project: project.id, paris: '' }
  const paris = await post('/servers', { name: 'Paris', host: '192.0.2.1' })
  await post('/servers', { name: 'Oslo', host: '192.0.2.2' })
  await page.route('**/api/v1/servers?**', async (route) => {
    const response = await route.fetch()
    const json = await response.json()
    for (const one of json.items) if (one.id === paris.id) one.status = 'online'
    return route.fulfill({ response, json })
  })
  return { project: project.id, paris: paris.id }
}

const serverOf = async (page: Page, podnest: Podnest, name: string) => {
  const all = await (await page.request.get(`${podnest.url}/api/v1/services`)).json()
  return all.items.find((one: { name: string }) => one.name === name)?.server_id
}

test('an app is made on the chosen server', async ({ page, podnest }) => {
  const { project, paris } = await start(page, podnest)
  await page.goto(`${podnest.url}/projects/${project}/new-app`)
  const server = page.getByLabel(label, { exact: true })
  // Podnest's own server stays the default, and one that was never checked cannot be chosen.
  await expect(server).toHaveValue('srv_local')
  await expect(server.getByRole('option', { name: 'Oslo (not checked)' })).toBeDisabled()
  await expect(page.getByText('must point to this server')).toHaveCount(0)
  await server.selectOption('Paris')
  await expect(page.getByText('must point to this server')).toBeVisible()
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
  expect(await serverOf(page, podnest, 'Web')).toBe(paris)
  const details = page.getByRole('region', { name: 'Details' })
  await expect(details.getByRole('link', { name: 'Paris' })).toHaveAttribute(
    'href',
    `/servers/${paris}`,
  )

  // The address from Podnest would lead to Podnest's own server, so there is none.
  await page.getByRole('link', { name: 'Only its own domains' }).click()
  await expect(page.getByText('This app has no address of its own')).toBeVisible()
  await expect(page.getByText('Add a domain of your own that leads to that server.')).toBeVisible()
})

test('an app is copied to the chosen server', async ({ page, podnest }) => {
  const { project, paris } = await start(page, podnest)
  await page.goto(`${podnest.url}/projects/${project}/new-app`)
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
  const parts = page.getByRole('navigation', { name: 'Parts' })
  await parts.getByRole('link', { name: 'Settings' }).click()
  await page.getByRole('button', { name: 'Copy app' }).click()
  const form = page.getByRole('dialog', { name: 'Copy Web', exact: true })
  // It stays where the original is, unless somebody chooses.
  await expect(form.getByLabel(label, { exact: true })).toHaveValue('srv_local')
  await form.getByLabel(label, { exact: true }).selectOption('Paris')
  await form.getByRole('button', { name: 'Copy app' }).click()
  const question = page.getByRole('dialog', { name: 'Copy Web to Web copy?' })
  await expect(question).toContainText('neither side can reach the other by its name: Web.')
  await question.getByRole('button', { name: 'Create the copy' }).click()
  await expect(page.getByRole('heading', { name: 'Web copy', level: 1 })).toBeVisible()
  expect(await serverOf(page, podnest, 'Web copy')).toBe(paris)
})

test('a database is made on the chosen server', async ({ page, podnest }) => {
  const { paris } = await start(page, podnest)
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  await page.request.post(`${podnest.url}/api/v1/projects`, {
    data: { team_id: me.teams[0].id, name: 'Blog' },
    headers: { Origin: podnest.url },
  })
  await page.goto(`${podnest.url}/databases/new`)
  const project = page.getByLabel('Project', { exact: true })
  const places = ['Blog / production', 'Shop / production']
  await expect
    .poll(async () => (await project.locator('option').allTextContents()).toSorted())
    .toEqual(places)
  await project.selectOption({ label: 'Blog / production' })
  await page.getByLabel('Name', { exact: true }).fill('Shop DB')
  await page.getByLabel(label, { exact: true }).selectOption('Paris')
  await page.getByRole('button', { name: 'Create database' }).click()
  await expect(page.getByRole('link', { name: 'Open the database' })).toBeVisible()
  expect(await serverOf(page, podnest, 'Shop DB')).toBe(paris)
  await page.getByRole('link', { name: 'Open the database' }).click()
  await expect(page.getByRole('main').getByRole('link', { name: 'Paris' })).toHaveAttribute(
    'href',
    `/servers/${paris}`,
  )
})

test('a Compose project is made on the chosen server', async ({ page, podnest }) => {
  const { project, paris } = await start(page, podnest)
  await page.goto(`${podnest.url}/compose/new/${project}`)
  await page.getByLabel('Name', { exact: true }).fill('Stack')
  await page.getByLabel(label, { exact: true }).selectOption('Paris')
  await page.getByLabel('Compose file').fill('services:\n  web:\n    image: nginx:1.29\n')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const ask = page.getByRole('dialog')
  await expect(ask).toContainText('It gets no web address')
  await ask.getByRole('button', { name: 'Create anyway' }).click()
  await expect(page.getByRole('heading', { name: 'Stack', level: 1 })).toBeVisible()
  expect(await serverOf(page, podnest, 'Stack')).toBe(paris)
  const top = page.getByRole('main')
  await expect(top.getByText('Docker Compose · Pasted in · Server Paris')).toBeVisible()
  await expect(top.getByRole('link', { name: 'Paris' })).toHaveAttribute(
    'href',
    `/servers/${paris}`,
  )
})

test('a one-click service is installed on the chosen server', async ({ page, podnest }) => {
  const { paris } = await start(page, podnest)
  await page.goto(`${podnest.url}/templates`)
  await expect(page.getByRole('heading', { name: 'One-click services', level: 1 })).toBeVisible()
  await page.route(/\/api\/v1\/templates\/blog$/, (route) =>
    route.fulfill({
      json: {
        slug: 'blog',
        name: 'Blog',
        description: 'Writes.',
        tags: [],
        needs: [],
        version: '1.0',
        license: 'MIT',
        variables: [],
        compose: 'services: {}',
      },
    }),
  )
  let sent: { server_id?: string } | undefined
  await page.route(/\/api\/v1\/templates\/blog\/install$/, (route) => {
    sent = route.request().postDataJSON()
    return route.fulfill({
      status: 400,
      json: { error: { code: 'invalid', message: 'Not in this test.' } },
    })
  })
  await page.goto(`${podnest.url}/templates/blog`)
  await page.getByLabel(label, { exact: true }).selectOption('Paris')
  await page.getByRole('button', { name: 'Install', exact: true }).click()
  await expect(page.getByText('Not in this test.')).toBeVisible()
  expect(sent?.server_id).toBe(paris)
})

test('with one server there is nothing to choose', async ({ page, podnest }) => {
  const { project } = await start(page, podnest, false)
  for (const path of [
    `/projects/${project}/new-app`,
    `/compose/new/${project}`,
    '/databases/new',
  ]) {
    const servers = page.waitForResponse(/\/api\/v1\/servers\?/)
    await page.goto(podnest.url + path)
    await servers
    await expect(page.getByLabel('Name', { exact: true })).toBeVisible()
    await expect(page.getByLabel(label, { exact: true })).toHaveCount(0)
  }

  await page.goto(`${podnest.url}/projects/${project}/new-app`)
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const details = page.getByRole('region', { name: 'Details' })
  await expect(details.getByText('Limits')).toBeVisible()
  await expect(details.getByText('Server', { exact: true })).toHaveCount(0)

  await page.goto(`${podnest.url}/compose/new/${project}`)
  await page.getByLabel('Name', { exact: true }).fill('Stack')
  await page
    .getByLabel('Compose file')
    .fill('services:\n  web:\n    image: nginx:1.29\n    ports: ["80"]\n')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByText('Docker Compose · Pasted in', { exact: true })).toBeVisible()
})

test('without "Runs apps" on its own server, the other one is taken', async ({ page, podnest }) => {
  const { project, paris } = await start(page, podnest)
  await page.route('**/api/v1/servers?**', async (route) => {
    const response = await route.fetch()
    const json = await response.json()
    for (const one of json.items) {
      one.status = 'online'
      one.roles = one.id === paris ? ['run'] : ['build']
    }
    return route.fulfill({ response, json })
  })
  const servers = page.waitForResponse(/\/api\/v1\/servers\?/)
  await page.goto(`${podnest.url}/projects/${project}/new-app`)
  await servers
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await expect(page.getByLabel(label, { exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
  expect(await serverOf(page, podnest, 'Web')).toBe(paris)
})
