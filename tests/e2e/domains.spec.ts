import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

type Domain = Record<string, unknown> & {
  id: string
  host: string
  status: string
}

/** An app made through the real API, or a Compose project with this file and these pages. */
async function makeApp(page: Page, url: string, project_of?: { compose: string; web: unknown[] }) {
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
    name: 'Shop',
  })
  const environments = await get(`/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  if (project_of) {
    const made = await post('/compose', { environment_id, name: 'Shop', ...project_of })
    return { id: made.id, path: `/compose/${made.id}/domains`, another: undefined }
  }
  const app = await post('/services', {
    environment_id,
    kind: 'app',
    name: 'Web',
  })
  const another = async (name: string) =>
    (await post('/services', { environment_id, kind: 'app', name })).id
  return { id: app.id, path: `/projects/${project.id}/apps/${app.id}/domains`, another }
}

/** Stands in for the routes of domains, to show states that need real DNS. */
async function standIn(page: Page, serviceId: string, domains: Domain[] = []) {
  const sent: { method: string; body: unknown }[] = []
  await page.route(`**/api/v1/services/${serviceId}/domains**`, async (route) => {
    const request = route.request()
    const method = request.method()
    const id = new URL(request.url()).pathname.split('/domains/')[1]
    if (method === 'GET') return route.fulfill({ json: { items: domains, next: null } })
    const body = request.postDataJSON()
    sent.push({ method, body })
    const index = domains.findIndex((domain) => domain.id === id)
    const made = `dom_${domains.length}`
    if (method === 'POST') {
      domains.push({
        id: made,
        path: '/',
        headers: {},
        access_rules: {},
        plain_http: false,
        parts: [],
        status: 'waiting_for_dns',
        dns_record: `A ${body.host} 203.0.113.7`,
        proof_record: `TXT _podnest.${body.host} podnest-team=1f0c`,
        ...body,
      })
    }
    if (method === 'PATCH') Object.assign(domains[index] ?? {}, body)
    if (method === 'DELETE') domains.splice(index, 1)
    await route.fulfill({
      json: { id: id ?? made, audit_event_id: 'aud_1' },
    })
  })
  return { domains, sent }
}

test('a domain of a project leads to the page that a person chooses', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url, {
    compose: 'services: { web: { image: a }, api: { image: b }, db: { image: c } }',
    web: [
      { service: 'web', port: 80 },
      { service: 'api', port: 80 },
      { service: 'api', port: 81 },
    ],
  })
  const saved = async () =>
    (await (await page.request.get(`${podnest.url}/api/v1/services/${app.id}/domains`)).json())
      .items
  await page.goto(podnest.url + app.path)
  await page.getByRole('button', { name: 'Add domain' }).click()
  await page.getByLabel('Domain', { exact: true }).fill('api.example')
  const choice = page.getByLabel('Page', { exact: true })
  await expect(choice.getByRole('option')).toHaveText([
    'The first page, or as in the settings',
    'api, port 80',
    'api, port 81',
    'web, port 80',
  ])
  await choice.selectOption('api, port 80')
  await page.getByRole('dialog').getByRole('button', { name: 'Add domain' }).click()
  const window = page.getByRole('dialog', { name: 'api.example' })
  await window.getByRole('button', { name: 'Close' }).click()
  await expect(page.getByText('api, port 80')).toBeVisible()
  expect(await saved()).toMatchObject([{ service: 'api', port: 80 }])

  await page.getByRole('button', { name: 'Change api.example' }).click()
  await expect(page.getByLabel('Port inside')).toHaveCount(0)
  await expect(choice).toHaveValue('api:80')
  await choice.selectOption('web, port 80')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('web, port 80')).toBeVisible()
  expect(await saved()).toMatchObject([{ service: 'web', port: 80 }])
})

test('a domain is added, changed, removed and brought back through the real routes', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const saved = async () =>
    (await (await page.request.get(`${podnest.url}/api/v1/services/${app.id}/domains`)).json())
      .items
  await page.goto(podnest.url + app.path)

  await page.getByRole('button', { name: 'Add domain' }).click()
  await page.getByLabel('Domain', { exact: true }).fill('shop.example')
  await page.getByRole('dialog').getByRole('button', { name: 'Add domain' }).click()
  const window = page.getByRole('dialog', { name: 'shop.example' })
  await expect(window.getByText('Waiting for DNS')).toBeVisible()
  await expect(window.getByText('must lead to this server')).toBeVisible()
  await window.getByRole('button', { name: 'Close' }).click()

  await page.getByRole('button', { name: 'Change shop.example' }).click()
  await page.getByLabel('Port inside').fill('8080')
  await page.getByLabel('Headers').fill('Set-Cookie: a=1')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByLabel('Headers')).toHaveAttribute('aria-invalid', 'true')
  await page.getByLabel('Headers').fill('X-Frame-Options: DENY')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Port 8080')).toBeVisible()
  expect(await saved()).toMatchObject([{ port: 8080, headers: { 'X-Frame-Options': 'DENY' } }])

  await page.getByRole('button', { name: 'Change shop.example' }).click()
  await page.getByLabel('Port inside').fill('')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Port 8080')).toHaveCount(0)
  expect((await saved())[0].port ?? null).toBeNull()

  await page.getByRole('button', { name: 'Change shop.example' }).click()
  await expect(page.getByLabel('Also answer without HTTPS')).not.toBeChecked()
  await page.getByLabel('Also answer without HTTPS').check()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Also without HTTPS')).toBeVisible()
  expect(await saved()).toMatchObject([{ plain_http: true }])
  await page.getByRole('button', { name: 'Switch shop.example off' }).click()
  await page.getByRole('button', { name: 'Switch off', exact: true }).last().click()
  await expect(page.getByText('Switched off', { exact: true }).last()).toBeVisible()
  expect((await saved())[0].is_off).toBe(true)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Switched off', { exact: true })).toHaveCount(0)
  expect((await saved())[0].is_off).toBe(false)

  await page.getByRole('button', { name: 'Lead www.shop.example to shop.example' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toBeVisible()

  await page.getByRole('button', { name: 'Remove www.shop.example' }).click()
  await page.getByRole('button', { name: 'Remove domain' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toBeVisible()
  expect(await saved()).toHaveLength(2)

  // All of them stand in one list, which leads to the app.
  await page.getByRole('link', { name: 'Domains', exact: true }).first().click()
  const table = page.getByRole('table', { name: 'Domains' })
  await expect(table.getByRole('row')).toHaveCount(3)
  await page.getByLabel('Find a domain or app').fill('www')
  await expect(table.getByRole('row')).toHaveCount(2)
  await table.getByRole('link', { name: 'Web' }).click()
  await expect(page).toHaveURL(podnest.url + app.path)
})

test('another app answers at a path of a domain', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const api = await app.another?.('Api')
  const added = await page.request.post(`${podnest.url}/api/v1/services/${app.id}/domains`, {
    data: { host: 'shop.example' },
    headers: { Origin: podnest.url },
  })
  expect(added.ok(), await added.text()).toBe(true)
  const saved = async () => {
    const all = await page.request.get(`${podnest.url}/api/v1/services/${app.id}/domains`)
    return (await all.json()).items[0].parts
  }
  await page.goto(podnest.url + app.path)

  await page.getByRole('button', { name: 'Change shop.example' }).click()
  await page.getByRole('button', { name: 'Set up' }).click()
  const window = page.getByRole('dialog', { name: 'Other apps at shop.example' })
  await window.getByLabel('Path', { exact: true }).fill('/api')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(window.getByText('Choose the app for /api.')).toBeVisible()
  await window.getByLabel('App', { exact: true }).selectOption('Api')
  await window.getByLabel('Leave /api out of what the app gets').check()
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Other apps at /api')).toBeVisible()
  expect(await saved()).toEqual([{ path: '/api', service_id: api, port: null, strip: true }])

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Other apps at /api')).toHaveCount(0)
  expect(await saved()).toEqual([])
})

test('a person adds a domain, sees what to set, and watches it go live', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const { domains, sent } = await standIn(page, app.id)
  await page.goto(podnest.url + app.path)

  await page.getByRole('button', { name: 'Add domain' }).click()
  await page.getByLabel('Domain', { exact: true }).fill('203.0.113.7')
  await page.getByRole('dialog').getByRole('button', { name: 'Add domain' }).click()
  await expect(page.getByText('This is an IP address')).toBeVisible()
  expect(sent).toEqual([])

  await page.getByLabel('Domain', { exact: true }).fill('https://Shop.example/cart')
  await page.getByRole('dialog').getByRole('button', { name: 'Add domain' }).click()
  const window = page.getByRole('dialog', { name: 'shop.example' })
  await expect(window.getByText('Waiting for DNS')).toBeVisible()
  await expect(window.getByText('203.0.113.7', { exact: true })).toBeVisible()
  expect(sent[0]?.body).toEqual({ host: 'shop.example', redirect_to: null })
  await expect(window.getByText('podnest-team=1f0c', { exact: true })).toBeVisible()
  await expect(window.getByText('_podnest', { exact: true })).toBeVisible()
  await expect(window.getByLabel('Copy the value of the TXT record')).toBeVisible()
  await window.getByText('It still does not work').click()
  await expect(window.getByText('dig +short A shop.example')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(window).toHaveCount(0)

  await page.getByRole('button', { name: 'Lead www.shop.example to shop.example' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toBeVisible()
  await page.getByRole('button', { name: 'What to do for shop.example', exact: true }).click()

  for (const domain of domains) Object.assign(domain, { status: 'live', proof_record: null })
  await expect(window.getByText('Live', { exact: true })).toBeVisible({
    timeout: 15_000,
  })
  await expect(window.getByText('Add this record')).toHaveCount(0)
  await expect(window.getByRole('link', { name: 'Open' })).toBeVisible()
  await window.getByRole('button', { name: 'Close' }).click()
  // On a phone the state stands below the name, so here one of each two is hidden.
  await expect(page.getByText('Live', { exact: true }).filter({ visible: true })).toHaveCount(2)
})

test('headers and redirects can be changed, and a domain removed', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const { sent } = await standIn(page, app.id, [
    {
      id: 'dom_a',
      host: 'blog.shop.example',
      path: '/',
      redirect_to: 'shop.example',
      headers: {},
      access_rules: {},
      plain_http: false,
      parts: [],
      status: 'live',
      problem: 'blog.shop.example leads to 198.51.100.7, which is not this server.',
    },
  ])
  await page.goto(podnest.url + app.path)
  await expect(page.getByText('leads to 198.51.100.7')).toBeVisible()
  await page.getByRole('button', { name: 'Change blog.shop.example' }).click()
  await page.getByLabel('see this site').check()
  await page.getByLabel('Headers').fill('X-Frame-Options')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Line 1 must look like this')).toBeVisible()
  await page.getByLabel('Headers').fill('X-Frame-Options: DENY')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('button', { name: 'Save' })).toHaveCount(0)
  expect(sent).toEqual([
    {
      method: 'PATCH',
      body: { redirect_to: null, headers: { 'X-Frame-Options': 'DENY' } },
    },
  ])

  await page.getByRole('button', { name: 'Remove blog.shop.example' }).click()
  await page.getByRole('button', { name: 'Remove domain' }).click()
  await expect(page.getByText('This app has no domain of its own yet.')).toBeVisible()
})

test('the setup of a tunnel names the DNS records that are in the way', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  // No name in these tests is on the internet.
  await page.route('**/tunnel/addresses', (route) =>
    route.fulfill({
      json: [
        { host: 'shop.example.com', leads_to: ['203.0.113.7'], known: true },
        { host: 'new.example.com', leads_to: [], known: true },
        { host: 'slow.example.com', leads_to: [], known: false },
      ],
    }),
  )
  await page.goto(`${podnest.url}/domains/tunnel`)
  await page.getByRole('button', { name: 'Set up tunnel' }).click()
  const window = page.getByRole('dialog', {
    name: 'Set up a Cloudflare Tunnel',
  })
  await expect(window).toContainText('These addresses go offline when the tunnel connects.')
  await expect(window).toContainText('shop.example.com')
  await expect(window).toContainText('Leads to 203.0.113.7')
  await expect(window).not.toContainText('new.example.com')
  await expect(window).toContainText('could not look up slow.example.com')
  await expect(window).toContainText('Delete these records at Cloudflare')
  await window.getByRole('button', { name: 'I made a tunnel myself' }).click()
  await expect(window).toContainText('so that they lead into it')
})

test('the Cloudflare Tunnel is switched on and off', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/domains/tunnel`)
  await expect(page.getByText('Off', { exact: true })).toBeVisible()

  await expect(page.getByText('only one level below your domain')).toBeVisible()

  const direct = page.getByLabel('If the tunnel is lost, let visitors reach the server directly')
  await expect(direct).not.toBeChecked()
  await direct.click()
  await expect(page.getByRole('dialog')).toContainText("everyone who knows this server's address")
  await page.getByRole('button', { name: 'Cancel' }).click()
  await expect(direct).not.toBeChecked()
  await direct.click()
  await page.getByRole('button', { name: 'Allow it' }).click()
  await expect(direct).toBeChecked()
  await page.reload()
  await expect(direct).toBeChecked()
  await direct.click()
  await expect(direct).not.toBeChecked()

  await page.getByRole('button', { name: 'Set up tunnel' }).click()
  const window = page.getByRole('dialog', {
    name: 'Set up a Cloudflare Tunnel',
  })
  await expect(window).toContainText('does not connect within 2 minutes')
  await window.getByRole('button', { name: 'I made a tunnel myself' }).click()
  await window.getByLabel('Tunnel token').fill('not a token')
  await window.getByRole('button', { name: 'Switch on' }).click()
  await expect(window.getByRole('alert')).toContainText('This is not the token of a tunnel.')

  await window.getByRole('button', { name: 'Podnest sets it up' }).click()
  await expect(window.getByRole('alert')).toHaveCount(0)
  await window.getByLabel('API token', { exact: true }).fill('a-secret-token')
  await window.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByText('Connecting', { exact: true })).toBeVisible()
  await expect(page.getByText('Podnest adds them')).toBeVisible()
  await expect(page.locator('body')).not.toContainText('a-secret-token')

  await page.getByRole('button', { name: 'Switch off' }).click()
  await page.getByRole('button', { name: 'Switch off' }).last().click()
  await expect(page.getByText('Off', { exact: true })).toBeVisible()
})

test('the login gate of an app is switched on, undone and switched off', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const isOn = async () =>
    (await (await page.request.get(`${podnest.url}/api/v1/services/${app.id}/login-gate`)).json())
      .on
  await page.goto(podnest.url + app.path)
  const gate = page.getByRole('region', { name: 'Login gate' })
  await expect(gate.getByText('Everyone can open this app')).toBeVisible()

  await gate.getByRole('button', { name: 'Switch the gate on' }).click()
  await expect(page.getByRole('dialog')).toContainText('up to an hour')
  await page.getByRole('button', { name: 'Cancel' }).click()
  expect(await isOn()).toBe(false)

  await gate.getByRole('button', { name: 'Switch the gate on' }).click()
  await page.getByRole('button', { name: 'Switch on', exact: true }).click()
  await expect(gate.getByText('Only your team can open this app')).toBeVisible()
  expect(await isOn()).toBe(true)

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(gate.getByText('Everyone can open this app')).toBeVisible()
  expect(await isOn()).toBe(false)

  await gate.getByRole('button', { name: 'Switch the gate on' }).click()
  await page.getByRole('button', { name: 'Switch on', exact: true }).click()
  await gate.getByRole('button', { name: 'Switch the gate off' }).click()
  await page.getByRole('button', { name: 'Switch off', exact: true }).click()
  await expect(gate.getByText('Everyone can open this app')).toBeVisible()
  expect(await isOn()).toBe(false)
})

test('the domains page says whether each deploy gets its own address', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  let certificate: Record<string, unknown> = { host: null, state: 'missing' }
  await page.route('**/api/v1/domains/wildcard', (route) => route.fulfill({ json: certificate }))
  const part = page.getByRole('region', { name: 'An address for each deploy' })
  await page.goto(`${podnest.url}/domains`)
  await expect(page.getByText('You have no apps yet.')).toBeVisible()
  await expect(part).toHaveCount(0)

  certificate = { host: '*.apps.example.com', state: 'missing' }
  await page.reload()
  await expect(part.getByText('Off', { exact: true })).toBeVisible()
  await expect(part.getByText('Connect your DNS account to give every deploy')).toBeVisible()
  await expect(part.getByRole('link', { name: 'Connect DNS account' })).toBeVisible()

  certificate = {
    ...certificate,
    state: 'failed',
    problem: 'The token may not change this zone.',
  }
  await page.reload()
  await expect(part.getByText('The token may not change this zone.')).toBeVisible()

  // The old certificate still works while its renewal fails.
  certificate = {
    ...certificate,
    state: 'ready',
    expires_at: Date.UTC(2027, 2, 30, 12),
  }
  await page.reload()
  await expect(part.getByText('On', { exact: true })).toBeVisible()
  await expect(part.getByText('2027')).toBeVisible()
  await expect(part.getByText('The token may not change this zone.')).toBeVisible()
})

test('Podnest creates the DNS records of a domain only after a click, and removes them again', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const lead = 'A shop.example 203.0.113.7'
  const proof = 'TXT _podnest.shop.example podnest-team=1f0c'
  const dns = {
    account: 'Our Cloudflare',
    zone: 'shop.example',
    state: 'possible',
    missing: [lead, proof],
    made: [] as string[],
    problem: null as string | null,
  }
  const { domains } = await standIn(page, app.id, [
    {
      id: 'dom_a',
      host: 'shop.example',
      path: '/',
      headers: {},
      access_rules: {},
      plain_http: false,
      parts: [],
      status: 'waiting_for_dns',
      dns_record: lead,
      proof_record: proof,
      dns_account: dns,
    },
  ])
  const sent: string[] = []
  await page.route(`**/api/v1/services/${app.id}/domains/dom_a/records`, async (route) => {
    sent.push(route.request().method())
    dns.state = 'working'
    dns.problem = null
    await route.fulfill({ json: { id: 'dom_a', audit_event_id: 'aud_1' } })
  })
  await page.goto(podnest.url + app.path)
  await page.getByRole('button', { name: 'What to do for shop.example' }).click()
  const window = page.getByRole('dialog', { name: 'shop.example' })
  const account = window.getByRole('region', {
    name: 'DNS account Our Cloudflare',
  })
  await expect(account.getByText(lead)).toBeVisible()
  await expect(account.getByText(proof)).toBeVisible()
  await expect(window.getByText('Or add this record yourself')).toHaveCount(2)
  expect(sent).toEqual([])

  const create = account.getByRole('button', {
    name: 'Create the records at Our Cloudflare',
  })
  await create.click()
  await expect(account.getByText('Working', { exact: true })).toBeVisible()
  await expect(create).toHaveCount(0)
  expect(sent).toEqual(['POST'])

  dns.problem = 'Our Cloudflare does not answer.'
  await expect(account.getByText('Our Cloudflare does not answer.')).toBeVisible()
  await expect(account.getByText('Podnest tries again by itself.')).toBeVisible()

  // Another record is in the way, and a person can try again.
  const problem = 'shop.example already leads to 198.51.100.7. Remove that A record first.'
  Object.assign(dns, { state: 'failed', problem })
  await expect(account.getByText(problem)).toBeVisible()
  await create.click()
  await expect(account.getByText(problem)).toHaveCount(0)
  expect(sent).toEqual(['POST', 'POST'])

  Object.assign(dns, { state: 'made', missing: [], made: [lead, proof] })
  await expect(account.getByText('Created', { exact: true })).toBeVisible()
  await expect(window.getByText('Podnest created the record at Our Cloudflare')).toHaveCount(2)
  await expect(window.getByText('Add this record')).toHaveCount(0)
  await expect(window.getByText('Or add this record yourself')).toHaveCount(0)

  // A live domain still leads to its records, and removing it says what goes too.
  Object.assign(domains[0] ?? {}, { status: 'live', proof_record: null })
  await page.reload()
  await page.getByRole('button', { name: 'Remove shop.example' }).click()
  await expect(page.getByRole('dialog')).toContainText('removes what it created at Our Cloudflare')
  await page.getByRole('button', { name: 'Cancel' }).click()
  await page.getByRole('button', { name: 'Details for shop.example' }).click()
  await account.getByRole('button', { name: 'Remove from Our Cloudflare' }).click()
  const question = page.getByRole('dialog', {
    name: 'Remove the DNS records of shop.example?',
  })
  await expect(question).toContainText(lead)
  expect(sent).toEqual(['POST', 'POST'])
  await question.getByRole('button', { name: 'Remove records' }).click()
  await expect(account.getByText('Working', { exact: true })).toBeVisible()
  expect(sent).toEqual(['POST', 'POST', 'DELETE'])
  Object.assign(domains[0] ?? {}, { dns_account: null })
  await expect(account).toHaveCount(0)
})

test('an owner uses a name that the public DNS does not know', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  await page.goto(podnest.url + app.path)
  await page.getByRole('button', { name: 'Add domain' }).click()
  await page.getByLabel('Domain', { exact: true }).fill('app.home.example')
  await page.getByRole('dialog').getByRole('button', { name: 'Add domain' }).click()
  const window = page.getByRole('dialog', { name: 'app.home.example' })
  const part = window.getByRole('region', { name: 'DNS check' })
  await part.getByRole('button', { name: 'Use it anyway' }).click()
  const question = page.getByRole('dialog', {
    name: 'Use app.home.example without the DNS check?',
  })
  await expect(question.getByText('no longer checks whether the DNS')).toBeVisible()
  await question.getByRole('button', { name: 'Use it anyway' }).click()
  await expect(part.getByText('without the DNS check. Only people')).toBeVisible()
  await part.getByRole('button', { name: 'Check the DNS again' }).click()
  await expect(part.getByRole('button', { name: 'Use it anyway' })).toBeVisible()
})

test('a star gets its certificate only after a click, and can stop using the account', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  await page.goto(podnest.url + app.path)

  // The real routes: it is added, and no DNS account holds it.
  await page.getByRole('button', { name: 'Add domain' }).click()
  await page.getByLabel('Domain', { exact: true }).fill('a.*.example')
  await page.getByRole('dialog').getByRole('button', { name: 'Add domain' }).click()
  await expect(page.getByText('Write one name here, without a *.')).toBeVisible()
  await page.getByLabel('Domain', { exact: true }).fill('*.Shop.example')
  await page.getByRole('dialog').getByRole('button', { name: 'Add domain' }).click()
  const window = page.getByRole('dialog', { name: '*.shop.example' })
  const part = window.getByRole('region', { name: 'Certificate' })
  await expect(part.getByText('It needs the DNS account that holds shop.example')).toBeVisible()
  await expect(part.getByRole('link', { name: 'Connect a DNS account' })).toBeVisible()
  await expect(window.getByText('Podnest gets the certificate for HTTPS')).toHaveCount(0)
  await window.getByRole('button', { name: 'Close' }).click()
  await expect(page.getByRole('link', { name: '*.shop.example' })).toHaveCount(0)
  await expect(page.getByText('Needs a DNS account')).toBeVisible()

  // The rest needs a real DNS account, so it is shown.
  const star = {
    account: 'Our DNS',
    state: 'possible',
    expires_at: null as number | null,
  }
  const one = {
    id: 'dom_a',
    host: '*.shop.example',
    status: 'waiting_for_certificate',
    star_certificate: star,
  }
  await standIn(page, app.id, [{ path: '/', headers: {}, access_rules: {}, parts: [], ...one }])
  const sent: string[] = []
  await page.route(`**/api/v1/services/${app.id}/domains/dom_a/certificate`, async (route) => {
    sent.push(route.request().method())
    star.state = sent.length === 1 ? 'working' : 'possible'
    await route.fulfill({ json: { id: 'dom_a', audit_event_id: 'aud_1' } })
  })
  await page.reload()
  await page.getByRole('button', { name: /(Details|What to do) for \*\.shop\.example/ }).click()
  await expect(part.getByText('TXT record at _acme-challenge.shop.example')).toBeVisible()
  expect(sent).toEqual([])
  await part.getByRole('button', { name: 'Get the certificate through Our DNS' }).click()
  await expect(part.getByText('Podnest gets it through Our DNS')).toBeVisible()

  Object.assign(star, { state: 'made', expires_at: Date.UTC(2027, 2, 30, 12) })
  await expect(part.getByText('renews it before')).toContainText('2027', {
    timeout: 15_000,
  })
  await part.getByRole('button', { name: 'Stop using Our DNS' }).click()
  await page.getByRole('button', { name: 'Throw away' }).click()
  await expect(part.getByRole('button', { name: 'Get the certificate' })).toBeVisible()
  expect(sent).toEqual(['POST', 'DELETE'])

  // A single name only needs this if nobody from outside reaches the server.
  Object.assign(star, { expires_at: null })
  const home = { ...one, host: 'home.shop.example', status: 'waiting_for_dns' }
  await standIn(page, app.id, [{ path: '/', headers: {}, access_rules: {}, parts: [], ...home }])
  await page.reload()
  await page.getByRole('button', { name: /What to do for home\.shop\.example/ }).click()
  const offer = page.getByRole('dialog', { name: 'home.shop.example' })
  await expect(offer.getByText('You only need this if the internet cannot reach')).toBeVisible()
  await expect(offer.getByText('TXT record at _acme-challenge.home.shop.example')).toBeVisible()
})
