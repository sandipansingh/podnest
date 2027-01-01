import { expect, setUp, test } from './podnest.ts'

test('a place for alerts is added, tested, changed, deleted and brought back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers/alerts`)
  await page.getByRole('link', { name: 'Choose where they go' }).click()
  await page.getByRole('button', { name: 'Add a place' }).click()
  await page.getByLabel('Send them with').selectOption('email')
  await page.getByLabel('Name', { exact: true }).fill('On call')
  await page.getByLabel('Server', { exact: true }).fill('smtp.example.com')
  await page.getByLabel('Password (optional)').fill('very secret')
  await page.getByLabel('User name (optional)').fill('podnest')
  await page.getByLabel('From').fill('podnest@example.com')
  await page.getByLabel('To', { exact: true }).fill('ada@example.com')
  await page.getByRole('radio', { name: 'Only what I choose' }).check()
  await page.getByRole('checkbox', { name: 'A site is down, or back' }).check()
  const worked = page.getByRole('checkbox', { name: 'Also when a deploy worked' })
  await expect(worked).not.toBeChecked()
  await worked.check()
  await page.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'On call' })).toBeVisible()
  await expect(page.getByRole('checkbox', { name: 'A site is down, or back' })).toBeChecked()
  await expect(worked).toBeChecked()
  const server = page.getByLabel('Server', { exact: true })
  await expect(server).toHaveValue('smtp.example.com')

  // Only `web` runs in this test, so nothing sends the message.
  await page.getByRole('button', { name: 'Send a test message to On call' }).click()
  await expect(page.getByText(/still on its way/)).toBeVisible({
    timeout: 20_000,
  })

  // A saved password must not be sent to a new address.
  const password = page.getByLabel(/^Password/)
  await expect(password).toHaveValue('')
  await expect(page.getByText(/Leave it empty to keep it/)).toBeVisible()
  await server.fill('mail.example.com')
  await expect(page.getByText(/Fill it in again/)).toBeVisible()
  await password.fill('very secret')
  await page.getByRole('radio', { name: 'Nothing for now' }).check()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('button', { name: 'On call Email, paused' })).toBeVisible()
  await expect(server).toHaveValue('mail.example.com')
  await expect(password).toHaveValue('')

  await page.getByRole('button', { name: 'Delete On call' }).click()
  const question = page.getByRole('dialog', { name: 'Delete On call?' })
  await question.getByRole('button', { name: 'Delete place' }).click()
  await expect(page.getByText(/No place gets alerts yet/)).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(server).toHaveValue('mail.example.com')
})

test('alerts are shown with the name of what is wrong', async ({ page, podnest }) => {
  await setUp(page, podnest)
  // Only `engine` makes alerts, and it does not run here.
  const [server] = (await (await page.request.get(`${podnest.url}/api/v1/servers`)).json()).items
  const at = Date.now() - 3 * 60 * 60 * 1000
  const alert = {
    id: 'alt_1',
    team_id: 't',
    service_id: null,
    server_id: server.id,
    opened_at: at,
  }
  await page.route('**/api/v1/alerts?*', (route) => {
    const closed = route.request().url().includes('state=closed')
    const item = closed
      ? {
          ...alert,
          rule: 'server.lost',
          state: 'closed',
          closed_at: at + 5 * 60 * 1000,
        }
      : { ...alert, rule: 'disk.full', state: 'open', closed_at: null }
    return route.fulfill({ json: { items: [item], next: null } })
  })
  await page.goto(`${podnest.url}/servers/alerts`)
  await expect(
    page
      .getByRole('region', { name: 'Now' })
      .getByText(`The disk of ${server.name} is almost full`),
  ).toBeVisible()
  const earlier = page.getByRole('region', { name: 'Earlier' })
  await expect(earlier.getByText(`${server.name} did not answer`)).toBeVisible()
  await expect(earlier.getByRole('cell', { name: '5 min' })).toBeVisible()
  await page.getByRole('region', { name: 'Now' }).getByRole('listitem').click()
  await expect(page.getByRole('heading', { name: server.name, level: 1 })).toBeVisible()
  await page.getByRole('navigation', { name: 'Parts of the server' }).getByText('Alerts').click()
  await expect(page.getByRole('region', { name: 'Now' }).getByText(/almost full/)).toBeVisible()
})

test('an alert of a database names its project and opens the database', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const post = async (path: string, data: unknown) => {
    const headers = { Origin: podnest.url }
    const answer = await page.request.post(`${podnest.url}/api/v1${path}`, {
      data,
      headers,
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) =>
    (await page.request.get(`${podnest.url}/api/v1${path}`)).json()
  const project = await post('/projects', {
    team_id: (await get('/me')).teams[0].id,
    name: 'Corner Shop',
  })
  const [environment] = (await get(`/environments?project_id=${project.id}`)).items
  const database = await post('/services', {
    environment_id: environment.id,
    kind: 'database',
    name: 'Orders',
    database: { engine: 'postgres' },
  })
  await page.route('**/api/v1/alerts?*', (route) => {
    const item = {
      id: 'alt_1',
      team_id: 't',
      service_id: database.id,
      server_id: null,
      rule: 'backup.failed',
      state: 'open',
      opened_at: Date.now(),
      closed_at: null,
    }
    const open = route.request().url().includes('state=open')
    return route.fulfill({ json: { items: open ? [item] : [], next: null } })
  })
  await page.goto(`${podnest.url}/servers/alerts`)
  const now = page.getByRole('region', { name: 'Now' })
  await expect(now.getByText('The backup of Orders fails')).toBeVisible()
  await expect(now.getByText('Corner Shop')).toBeVisible()
  await now.getByRole('listitem').click()
  await expect(page.getByRole('heading', { name: 'Orders', level: 1 })).toBeVisible()
})

test('site checks are switched on and off again', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers/alerts`)
  await expect(page.getByText('Nothing is wrong right now.')).toBeVisible()
  const on = page.getByRole('button', {
    name: 'Switch on site checks and usage',
  })
  await on.click()
  await expect(page.getByRole('button', { name: 'Switch off site checks and usage' })).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(on).toBeVisible()
})

test('a place can be for one app or project only', async ({ page, podnest }) => {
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
  for (const [project, apps] of [
    ['Shop', ['storefront', 'checkout']],
    ['Blog', ['website']],
  ] as const) {
    const { id } = await post('/projects', { team_id, name: project })
    const environment_id = (await get(`/environments?project_id=${id}`)).items[0].id
    for (const name of apps) {
      const source = { kind: 'image', repo: 'nginx:1' }
      await post('/services', { environment_id, name, kind: 'app', source })
    }
  }

  await page.goto(`${podnest.url}/servers/alert-places`)
  await page.getByRole('button', { name: 'Add a place' }).click()
  await page.getByLabel('Send them with').selectOption('webhook')
  await page.getByLabel('Name', { exact: true }).fill('Shop chat')
  await page.getByLabel('Address', { exact: true }).fill('https://hooks.example.com/shop')
  await expect(page.getByRole('radio', { name: 'The whole team' })).toBeChecked()
  await page.getByRole('radio', { name: 'Only some apps or projects' }).check()
  // Nothing chosen must not mean everything.
  const add = page.getByRole('button', { name: 'Add', exact: true })
  await expect(add).toBeDisabled()
  await page.getByRole('checkbox', { name: 'checkout' }).check()
  await add.click()

  const place = page.getByRole('button', { name: 'Shop chat Webhook, only some apps' })
  await expect(place).toBeVisible()
  await page.reload()
  const shop = page.getByRole('checkbox', { name: 'Everything in Shop' })
  const checkout = page.getByRole('checkbox', { name: 'checkout' })
  await expect(checkout).toBeChecked()
  await expect(page.getByRole('checkbox', { name: 'storefront' })).not.toBeChecked()
  await shop.check()
  await expect(checkout).toBeDisabled()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Shop chat was changed.')).toBeVisible()
  const [saved] = (await get('/notification-targets')).items
  expect(saved.only).toHaveLength(1)
  expect(saved.only[0]).toMatch(/^prj_/)

  await page.getByRole('radio', { name: 'The whole team' }).check()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('button', { name: 'Shop chat Webhook', exact: true })).toBeVisible()
  expect((await get('/notification-targets')).items[0].only).toEqual([])
})
