import { expect, setUp, test } from './podnest.ts'

test('several services move from the page of a server, and one that cannot says why', async ({
  page,
  podnest,
}) => {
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
  const source = { kind: 'image', repo: 'nginx' }
  const web = await post('/services', { environment_id, kind: 'app', name: 'Web', source })
  const orders = await post('/services', {
    environment_id,
    kind: 'database',
    name: 'Orders',
    database: { engine: 'postgres' },
  })
  const files = await post('/services', { environment_id, kind: 'app', name: 'Files', source })

  // With one server there is nowhere to go.
  const home = `${podnest.url}/servers/${web.server_id ?? 'srv_local'}`
  const button = page.getByRole('button', { name: 'Move services' })
  await page.goto(home)
  await expect(page.getByRole('link', { name: 'Orders' })).toBeVisible()
  await expect(button).toHaveCount(0)

  const berlin = await post('/servers', { team_id, name: 'Berlin', host: '203.0.113.7' })
  // Only `engine` reaches servers and moves something, and it does not run here.
  await page.route('**/api/v1/servers?*', async (route) => {
    const answer = await route.fetch()
    const json = await answer.json()
    for (const one of json.items) if (one.id === berlin.id) one.status = 'online'
    await route.fulfill({ response: answer, json })
  })
  const gone = new Set<string>()
  await page.route('**/api/v1/services?*', async (route) => {
    const answer = await route.fetch()
    const json = await answer.json()
    for (const one of json.items) if (gone.has(one.id)) one.server_id = berlin.id
    await route.fulfill({ response: answer, json })
  })
  const sent: unknown[] = []
  const states: Record<string, { state: string | null; error?: string }> = {}
  await page.route('**/api/v1/services/*/move*', (route) => {
    const url = new URL(route.request().url())
    const id = url.pathname.split('/').at(-2)!
    if (route.request().method() === 'GET') {
      return route.fulfill({ json: { error: null, server_id: null, ...states[id] } })
    }
    if (id === files.id) {
      const message = 'It has a folder of its server, which cannot move with it.'
      return route.fulfill({ status: 409, json: { error: { code: 'conflict', message } } })
    }
    if (url.searchParams.get('plan') === 'true') {
      const warnings = ['Its addresses must lead to Berlin.']
      return route.fulfill({ status: 202, json: { change: { before: {}, after: {}, warnings } } })
    }
    sent.push([id, route.request().postDataJSON()])
    states[id] = { state: 'moving' }
    return route.fulfill({ json: { id, event_id: 'aud_1' } })
  })

  await page.reload()
  await button.click()
  const form = page.getByRole('dialog', { name: 'Move services from this server' })
  await expect(form.getByRole('button', { name: 'Continue' })).toBeDisabled()
  await form.getByLabel('All of Shop').check()
  await expect(form.getByLabel('Web')).toBeChecked()
  await form.getByLabel('Move to').selectOption('Berlin')
  await form.getByRole('button', { name: 'Continue' }).click()

  const question = page.getByRole('dialog', { name: 'Move 2 services to Berlin?' })
  const refused = question.getByRole('region', { name: 'These cannot move now' })
  await expect(refused.getByText('Files')).toBeVisible()
  await expect(refused.getByText('It has a folder of its server')).toBeVisible()
  const first = question.getByRole('region', { name: 'Web' })
  await expect(first.getByText('Its addresses must lead to Berlin.')).toBeVisible()
  expect(sent).toHaveLength(0)

  await question.getByRole('button', { name: 'Back' }).click()
  await expect(form.getByLabel('All of Shop')).toBeChecked()
  await form.getByLabel('Move to').selectOption('Berlin')
  await form.getByRole('button', { name: 'Continue' }).click()
  await question.getByRole('button', { name: 'Move 2 services' }).dblclick()
  const progress = page.getByRole('dialog', { name: 'Moving to Berlin' })
  await expect(progress.getByRole('listitem', { name: 'Orders' })).toContainText('Moving')
  const body = { server_id: berlin.id, old_server_hours: 24 }
  expect(sent).toEqual([
    [orders.id, body],
    [web.id, body],
  ])

  gone.add(orders.id)
  states[orders.id] = { state: null }
  states[web.id] = { state: 'failed', error: 'The disk of Berlin is full.' }
  const slow = { timeout: 10_000 }
  await expect(progress.getByRole('listitem', { name: 'Orders' })).toContainText('Moved', slow)
  const failed = progress.getByRole('listitem', { name: 'Web' })
  await expect(failed).toContainText('Did not move', slow)
  await expect(failed).toContainText('The disk of Berlin is full.')
  await progress.getByRole('button', { name: 'Close' }).click()
  await expect(page.getByRole('link', { name: 'Orders' })).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'Web' })).toBeVisible()
})
