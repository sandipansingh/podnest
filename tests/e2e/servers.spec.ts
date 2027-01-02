import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

async function addServer(page: Page, name = 'Berlin', host = '203.0.113.7') {
  await page.goto(new URL('/servers', page.url()).href)
  await page.getByRole('link', { name: 'Add server' }).click()
  const window = page.getByRole('dialog', { name: 'Add server' })
  await window.getByLabel('Name', { exact: true }).fill(name)
  await window.getByLabel('Address', { exact: true }).fill(host)
  await window.getByRole('button', { name: 'Continue' }).click()
  await expect(window.getByText(/mkdir -p ~\/\.ssh && echo 'ssh-ed25519 /)).toBeVisible()
  await window.getByRole('link', { name: 'Open the server' }).click()
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible()
}

const openTab = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts of the server' }).getByRole('link', { name }).click()

test('a server is added over SSH, checked, changed, removed and brought back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await addServer(page)
  await expect(page.getByText('root@203.0.113.7')).toBeVisible()
  await expect(page.getByText('Not checked')).toBeVisible()
  await expect(page.getByText(/mkdir -p ~\/\.ssh && echo 'ssh-ed25519 /)).toBeVisible()

  await openTab(page, 'Settings')
  await page.getByLabel('SSH port').fill('2222')
  await page.getByLabel('Builds side by side').fill('3')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('root@203.0.113.7:2222')).toBeVisible()
  await openTab(page, 'Overview')
  const summary = page.getByRole('region', { name: 'Summary' })
  await expect(summary.getByText('Builds side by side3')).toBeVisible()

  // Only `web` runs in this test, so the check stays in the queue.
  await page.getByRole('button', { name: 'Check server' }).click()
  await expect(page.getByText('Checking', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Check server' })).toBeDisabled()

  await openTab(page, 'Settings')
  await page.getByRole('button', { name: 'Remove server' }).click()
  const question = page.getByRole('dialog', {
    name: 'Remove the server Berlin?',
  })
  await question.getByRole('button', { name: 'Remove server' }).click()
  await expect(page.getByRole('heading', { name: 'Servers', level: 1 })).toBeVisible()
  await expect(page.getByRole('link', { name: /Berlin/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('link', { name: /Berlin/ })).toBeVisible()
})

test('a server is reached through another one', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Servers' }).click()
  await page.getByRole('link', { name: 'Add server' }).click()
  const window = page.getByRole('dialog', { name: 'Add server' })
  await expect(window.getByLabel('Address', { exact: true })).toBeVisible()
  // There is nothing to choose yet.
  await expect(window.getByLabel('Connect through')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await addServer(page, 'Door')

  await page.goto(new URL('/servers', page.url()).href)
  await page.getByRole('link', { name: 'Add server' }).click()
  await window.getByLabel('Name', { exact: true }).fill('Inside')
  await window.getByLabel('Address', { exact: true }).fill('10.0.0.2')
  await window.getByLabel('Connect through').selectOption({ label: 'Door' })
  await window.getByRole('button', { name: 'Continue' }).click()
  await window.getByRole('link', { name: 'Open the server' }).click()
  await expect(page.getByText('root@10.0.0.2')).toBeVisible()

  await openTab(page, 'Settings')
  const through = page.getByLabel('Connect through')
  await expect(through.locator('option:checked')).toHaveText('Door')
  await through.selectOption({ label: 'Nothing, directly' })
  await page.getByRole('button', { name: 'Save' }).click()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(through.locator('option:checked')).toHaveText('Door')

  await page.goto(new URL('/servers', page.url()).href)
  await page.getByRole('link', { name: /Door/ }).click()
  await openTab(page, 'Settings')
  await expect(page.getByLabel('SSH port')).toBeVisible()
  await expect(page.getByLabel('Connect through')).toHaveCount(0)
  await page.getByRole('button', { name: 'Remove server' }).click()
  const question = page.getByRole('dialog', { name: 'Remove the server Door?' })
  await question.getByRole('button', { name: 'Remove server' }).click()
  await expect(question.getByText(/Podnest reaches Inside through this server/)).toBeVisible()
})

test('wrong values of a new server are shown at their field', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Servers' }).click()
  await page.getByRole('link', { name: 'Add server' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Berlin')
  await page.getByLabel('Address', { exact: true }).fill('http://example.com')
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(page.getByText(/Use an IP address or a name/)).toBeVisible()

  await page.getByRole('button', { name: 'Own key' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Berlin')
  await page.getByLabel('Address', { exact: true }).fill('203.0.113.7')
  await page.getByLabel('Private key').fill('not a key')
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(page.getByLabel('Private key')).toHaveAttribute('aria-invalid', 'true')
  await page.keyboard.press('Escape')
  const question = page.getByRole('dialog', { name: 'Close without saving?' })
  await question.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page).toHaveURL(/\/servers$/)
})

test('the server Podnest runs on can be renamed, but not removed', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Servers' }).click()
  await page
    .getByRole('row', { name: /Podnest runs here/ })
    .getByRole('link')
    .click()
  await expect(page.getByText('Podnest runs here')).toBeVisible()
  await openTab(page, 'Settings')
  await expect(page.getByRole('button', { name: 'Remove server' })).toHaveCount(0)
  await expect(page.getByLabel('Address', { exact: true })).toHaveCount(0)
  await page.getByLabel('Name', { exact: true }).fill('Home')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('heading', { name: 'Home', level: 1 })).toBeVisible()
  await openTab(page, 'Containers')
  await expect(page.getByRole('heading', { name: 'Containers', exact: true })).toBeVisible()
  await openTab(page, 'Safety')
  await expect(page).toHaveURL(/\/server-safety\//)
})

test('a new key is only trusted after a clear question', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await addServer(page)
  // Podnest knows a key only after `engine` has connected, which does not run here.
  await page.route('**/api/v1/servers/srv_*', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback()
    const answer = await route.fetch()
    const problem = 'The server at 203.0.113.7 now shows another key than before.'
    const json = {
      ...(await answer.json()),
      fingerprint: 'SHA256:old',
      status: 'offline',
      problem,
    }
    await route.fulfill({ response: answer, json })
  })
  let checks = 0
  page.on('request', (request) => {
    if (request.url().endsWith('/check')) checks += 1
  })
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('another key than before')
  await openTab(page, 'Settings')

  const fingerprint = page.getByLabel('Fingerprint of the new key')
  const trust = page.getByRole('button', { name: 'Trust new key' })
  const question = page.getByRole('dialog', {
    name: 'Trust the new key of Berlin?',
  })
  await fingerprint.fill('wrong')
  await trust.click()
  await question.getByRole('button', { name: 'Trust new key' }).click()
  await expect(question).toBeHidden()
  await expect(fingerprint).toHaveAttribute('aria-invalid', 'true')
  expect(checks).toBe(0)

  await fingerprint.fill(`SHA256:${'A'.repeat(43)}`)
  await trust.click()
  await question.getByRole('button', { name: 'Trust new key' }).click()
  await expect.poll(() => checks).toBe(1)
})

test('the visitors of a server can come through another one', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await addServer(page)
  // Only a server that was checked can be chosen, and `engine`, which checks, does not run here.
  const home = { id: 'srv_home', name: 'Home' }
  let through: string | null = null
  await page.route('**/api/v1/servers/*/front', async (route) => {
    if (route.request().method() === 'PUT') {
      through = route.request().postDataJSON().through
      return route.fulfill({ json: { change_id: 'chg_1', undoable: false, result: {} } })
    }
    const json = { through: through ? home : null, behind: [], possible: [home] }
    await route.fulfill({ json })
  })
  await openTab(page, 'Settings')
  const visitors = page.getByRole('region', { name: 'Visitors' })
  await expect(visitors.getByText('They come to this server itself')).toBeVisible()
  await visitors.getByRole('button', { name: 'Change' }).click()
  const window = page.getByRole('dialog', { name: 'How do visitors reach Berlin?' })
  await expect(window.getByRole('button', { name: 'Save' })).toBeDisabled()
  await window.getByLabel('Visitors come').selectOption('through Home')
  await expect(window.getByText('must reach port 443 of Berlin (203.0.113.7)')).toBeVisible()
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(visitors.getByText('They come through Home')).toBeVisible()
  expect(through).toBe('srv_home')

  await visitors.getByRole('button', { name: 'Change' }).click()
  await window.getByLabel('Visitors come').selectOption('to this server itself')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(visitors.getByText('They come to this server itself')).toBeVisible()
})

test('the key of Podnest is changed after a clear question', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await addServer(page)
  // `engine` has not connected, which does not run here.
  await page.route('**/api/v1/servers/srv_*', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback()
    const answer = await route.fetch()
    const json = { ...(await answer.json()), fingerprint: 'SHA256:old', status: 'online' }
    await route.fulfill({ response: answer, json })
  })
  const sent: object[] = []
  await page.route('**/api/v1/servers/srv_*/change-key', (route) => {
    sent.push(route.request().postDataJSON())
    return route.fulfill({ json: { id: 'srv_1', audit_event_id: 'evt_1' } })
  })
  await page.reload()
  await openTab(page, 'Settings')
  await page.getByLabel('Take the old key off the server').check()
  await page.getByRole('button', { name: 'Change key' }).click()
  const question = page.getByRole('dialog', { name: 'Change the key for Berlin?' })
  await expect(question.getByText('takes the old key off the server')).toBeVisible()
  await question.getByRole('button', { name: 'Change key' }).click()
  await expect(question).toBeHidden()
  expect(sent).toEqual([{ private_key: null, remove_old: true }])
})

test('someone who may only look sees no buttons that change something', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await addServer(page)
  await page.route('**/api/v1/me', async (route) => {
    const answer = await route.fetch()
    const me = await answer.json()
    for (const team of me.teams) Object.assign(team, { role: 'Viewer', permissions: ['*.read'] })
    await route.fulfill({ response: answer, json: me })
  })
  await page.reload()
  await expect(page.getByRole('heading', { name: 'Berlin', level: 1 })).toBeVisible()
  await expect(page.getByRole('button', { name: /Check|Save|Remove/ })).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'Alerts' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Safety' })).toHaveCount(0)
  await page.getByRole('link', { name: 'Servers' }).last().click()
  await expect(page.getByRole('link', { name: /Berlin/ })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Add server' })).toHaveCount(0)
})

test('a server shows what it uses, or where to switch that on', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const [server] = (await (await page.request.get(`${podnest.url}/api/v1/servers`)).json()).items
  await page.goto(`${podnest.url}/servers/${server.id}`)
  await expect(page.getByText('Usage is not measured')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Switch on' })).toBeVisible()

  // Only `engine` measures, and it does not run here.
  const GB = 1024 ** 3
  const now = Date.now()
  const sample = {
    memory_bytes: 2 * GB,
    disk_bytes: 20 * GB,
    net_in: 0,
    net_out: 0,
  }
  const all = {
    cpu_total_milli: 4000,
    memory_total_bytes: 8 * GB,
    disk_total_bytes: 80 * GB,
    swap_bytes: 1.2 * GB,
    swap_total_bytes: 2 * GB,
  }
  const items = [
    { ...sample, ...all, at: now, cpu_milli: 400 },
    { ...sample, ...all, at: now - 60_000, cpu_milli: 1800 },
  ]
  await page.route('**/usage?*', (route) => route.fulfill({ json: { items, next: null } }))
  const asked: (string | null)[] = []
  await page.route('**/usage/history?*', (route) => {
    asked.push(new URL(route.request().url()).searchParams.get('hours'))
    const steps = items.toReversed().map((one) => ({
      ...one,
      cpu_highest_milli: one.cpu_milli,
      memory_highest_bytes: one.memory_bytes,
      net_in_bytes: 0,
      net_out_bytes: 0,
    }))
    const times = { from: now - 3_600_000, to: now + 60_000, step_ms: 60_000 }
    return route.fulfill({ json: { on: true, ...times, items: steps } })
  })
  await page.reload()
  const live = page.getByRole('region', { name: 'Live' })
  await expect(live.getByText('10%')).toBeVisible()
  await expect(live.getByText('0.4 of 4 cores')).toBeVisible()
  await expect(live.getByText('of 8 GB')).toBeVisible()
  await expect(live.getByText('Swap: 1.2 GB of 2 GB')).toBeVisible()
  await expect(page.getByRole('region', { name: 'Disk' }).getByText('25%')).toBeVisible()

  // The chart can be read with the arrow keys too.
  const history = page.getByRole('region', { name: 'History' })
  await expect(history.getByText('Highest: 1.8 cores')).toBeVisible()
  const line = history.getByRole('slider', { name: 'CPU over time' })
  await expect(line).toHaveAttribute('aria-valuetext', /^0.4 cores at /)
  await line.press('ArrowLeft')
  await expect(line).toHaveAttribute('aria-valuetext', /^1.8 cores at /)
  await history.getByRole('button', { name: 'Memory' }).click()
  await expect(history.getByText('Highest: 2 GB')).toBeVisible()
  await history.getByRole('button', { name: 'Month' }).click()
  await expect.poll(() => asked).toContain('720')

  await page.goto(`${podnest.url}/servers`)
  await expect(page.getByRole('cell', { name: '20 GB / 80 GB' })).toBeVisible()
  for (const item of items) item.disk_bytes = 70 * GB
  await page.reload()
  await expect(page.getByRole('cell', { name: /70 GB ?, almost full/ })).toBeVisible()
})

test('what runs on a server shows what it uses, the heaviest first', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { Origin: podnest.url }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) =>
    (await page.request.post(api + path, { data, headers })).json()
  const team_id = (await get('/me')).teams[0].id
  const berlin = await post('/servers', {
    team_id,
    name: 'Berlin',
    host: '203.0.113.7',
  })
  const project = await post('/projects', { team_id, name: 'Shop' })
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const ids: string[] = []
  for (const name of ['Quiet', 'Light', 'Heavy']) {
    const source = { kind: 'image', repo: 'nginx' }
    ids.push((await post('/services', { environment_id, kind: 'app', name, source })).id)
  }
  const [, light, heavy] = ids
  // Only `engine` measures and starts copies, and it does not run here.
  await page.route('**/api/v1/services?*', async (route) => {
    const answer = await route.fetch()
    const json = await answer.json()
    for (const one of json.items) {
      if (one.id === heavy) one.copies_on = [berlin.id]
      else one.server_id = berlin.id
    }
    await route.fulfill({ response: answer, json })
  })
  await page.route('**/api/v1/servers/*/heaviest', (route) => {
    const usage = (service_id?: string, memory = 0, cpu_milli = 0) => ({
      service_id,
      at: Date.now(),
      cpu_milli,
      memory_bytes: memory * 1024 ** 2,
    })
    return route.fulfill({
      json: { items: [usage(heavy, 612, 350), usage(light, 48, 10)] },
    })
  })
  await page.goto(`${podnest.url}/servers/${berlin.id}`)
  const rows = page.getByRole('region', { name: 'Runs here' }).getByRole('listitem')
  await expect(rows).toHaveText([
    /Heavy.*Copy.*612 MB.*0.35 cores/,
    /Light.*48 MB/,
    /Quiet.*Not measured/,
  ])
})
