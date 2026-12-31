import { expect, setUp, test } from './podnest.ts'

test('an app moves to another server after its warnings were shown', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { Origin: podnest.url }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) =>
    (await page.request.post(api + path, { data, headers })).json()
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const source = { kind: 'image', repo: 'nginx' }
  const app = await post('/services', { environment_id, kind: 'app', name: 'Web', source })
  const settings = `${podnest.url}/projects/${project.id}/apps/${app.id}/settings`

  // With one server there is nowhere to go.
  await page.goto(settings)
  await expect(page.getByRole('button', { name: 'Delete app' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Move to another server' })).toHaveCount(0)

  const berlin = await post('/servers', { team_id, name: 'Berlin', host: '203.0.113.7' })
  await post('/servers', { team_id, name: 'Oslo', host: '203.0.113.8' })
  // Only `engine` reaches servers and moves an app, and it does not run here.
  await page.route('**/api/v1/servers?*', async (route) => {
    const answer = await route.fetch()
    const json = await answer.json()
    for (const one of json.items) if (one.id === berlin.id) one.status = 'online'
    await route.fulfill({ response: answer, json })
  })
  let moved = false
  await page.route(`**/api/v1/services/${app.id}`, async (route) => {
    const answer = await route.fetch()
    const json = await answer.json()
    await route.fulfill({
      response: answer,
      json: moved ? { ...json, server_id: berlin.id } : json,
    })
  })
  const sent: unknown[] = []
  let state: Record<string, unknown> = { state: null, error: null, server_id: null }
  await page.route(`**/api/v1/services/${app.id}/move*`, (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: state })
    if (route.request().url().includes('plan=true')) {
      const warnings = ['Earlier versions stay behind.']
      return route.fulfill({ status: 202, json: { change: { before: {}, after: {}, warnings } } })
    }
    sent.push(route.request().postDataJSON())
    state = { state: 'moving', error: null, server_id: berlin.id }
    return route.fulfill({ json: { id: app.id, event_id: 'aud_1' } })
  })

  await page.reload()
  await page.getByRole('button', { name: 'Move to another server' }).click()
  const form = page.getByRole('dialog', { name: 'Move Web to another server' })
  await expect(form.getByRole('option', { name: 'Oslo (not online)' })).toBeDisabled()
  await form.getByLabel('Move to').selectOption('Berlin')
  await form.getByRole('button', { name: 'Continue' }).click()
  const question = page.getByRole('dialog', { name: 'Move Web to Berlin?' })
  await expect(question.getByText('Earlier versions stay behind.')).toBeVisible()
  expect(sent).toHaveLength(0)

  const moving = page.getByRole('status', { name: 'Moving to Berlin' })
  await question.getByRole('button', { name: 'Move it' }).dblclick()
  await expect(moving).toBeVisible()
  expect(sent).toEqual([{ server_id: berlin.id, old_server_hours: 24 }])
  // It is still said after the page was opened again.
  await page.reload()
  await expect(moving).toBeVisible()

  state = { state: 'failed', error: 'The disk of Berlin is full.', server_id: berlin.id }
  await expect(page.getByText('Did not move to Berlin')).toBeVisible({ timeout: 10_000 })
  await expect(page.getByText('The disk of Berlin is full.')).toBeVisible()
  await expect(page.getByText('It is still on this server.')).toBeVisible()

  await page.getByRole('button', { name: 'Move to another server' }).click()
  await form.getByLabel('Move to').selectOption('Berlin')
  await form.getByRole('button', { name: 'Continue' }).click()
  await question.getByRole('button', { name: 'Move it' }).click()
  await expect(moving).toBeVisible()
  moved = true
  state = { state: null, error: null, server_id: null }
  await expect(page.getByText('It runs on Berlin.')).toBeVisible({ timeout: 10_000 })
})

test('a service with data says that only a copy of it stays behind', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { Origin: podnest.url }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(api + path, { data, headers })
    expect(answer.ok(), await answer.text()).toBe(true)
    return answer.json()
  }
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  await post('/servers', { team_id, name: 'Berlin', host: '203.0.113.7' })
  const database = await post('/services', {
    environment_id,
    kind: 'database',
    name: 'Orders',
    database: { engine: 'postgres' },
  })
  const compose = 'services: { web: { image: "nginx:1.29" } }'
  const stack = await post('/compose', { environment_id, name: 'Stack', compose })
  // Installing a one-click service is the work of `engine`.
  const blog = {
    ...(await get(`/services/${stack.id}`)),
    id: 'svc_1',
    kind: 'template',
    name: 'Blog',
    settings: { template: 'blog' },
    live_deploy_id: 'dep_1',
  }
  const deploy = { id: 'dep_1', service_id: 'svc_1', state: 'ready', created_at: Date.now() }
  let newest: object = { ...deploy, live: true }
  await page.route(/\/services\/svc_1$/, (route) => route.fulfill({ json: blog }))
  await page.route(/\/services\/svc_1\/move$/, (route) =>
    route.fulfill({ json: { state: null, error: null, server_id: null } }),
  )
  await page.route(/\/deploys\?.*svc_1/, (route) =>
    route.fulfill({ json: { items: [newest], next: null } }),
  )

  const move = page.getByRole('button', { name: 'Move to another server' })
  for (const [path, name] of [
    [`databases/${database.id}`, 'Orders'],
    [`compose/${stack.id}`, 'Stack'],
    ['templates/installed/svc_1', 'Blog'],
  ]) {
    await page.goto(`${podnest.url}/${path}/settings`)
    await move.click()
    const form = page.getByRole('dialog', { name: `Move ${name} to another server` })
    await expect(form.getByLabel('Keep a copy of the data on this server')).toHaveValue('24')
    await form.getByRole('button', { name: 'Cancel' }).click()
  }

  // An update keeps a copy of its own on the old server until it has ended.
  newest = { ...deploy, id: 'dep_2', state: 'building' }
  await page.reload()
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Blog')
  await expect(move).toHaveCount(0)
})
