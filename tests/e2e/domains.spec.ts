import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

type Domain = Record<string, unknown> & {
  id: string
  host: string
  status: string
}

/** An app made through the real API. */
async function makeApp(page: Page, url: string) {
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
  const app = await post('/services', {
    environment_id,
    kind: 'app',
    name: 'Web',
  })
  return { id: app.id, path: `/projects/${project.id}/apps/${app.id}/domains` }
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
    if (method === 'POST') {
      domains.push({
        id: `dom_${domains.length}`,
        path: '/',
        headers: {},
        access_rules: {},
        status: 'waiting_for_dns',
        dns_record: `A ${body.host} 203.0.113.7`,
        proof_record: `TXT _podnest.${body.host} podnest-team=1f0c`,
        ...body,
      })
    }
    if (method === 'PATCH') Object.assign(domains[index] ?? {}, body)
    if (method === 'DELETE') domains.splice(index, 1)
    await route.fulfill({
      json: { id: id ?? 'dom_new', audit_event_id: 'aud_1' },
    })
  })
  return { domains, sent }
}

test('a domain is added, changed, removed and brought back through the real routes', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await makeApp(page, podnest.url)
  const saved = async () =>
    (await (await page.request.get(`${podnest.url}/api/v1/services/${app.id}/domains`)).json())
      .items
  await page.getByRole('link', { name: 'Domains' }).first().click()
  await page.getByRole('link', { name: 'Web' }).click()
  await expect(page).toHaveURL(podnest.url + app.path)

  await page.getByRole('button', { name: 'Add domain' }).click()
  await page.getByLabel('Domain', { exact: true }).fill('shop.example')
  await page.getByRole('button', { name: 'Add domain' }).click()
  await expect(page.getByText('Waiting for DNS')).toBeVisible()
  await expect(page.getByText('must lead to this server')).toBeVisible()

  await page.getByRole('button', { name: 'Change shop.example' }).click()
  await page.getByLabel('Port of the app').fill('8080')
  await page.getByLabel('Headers').fill('Set-Cookie: a=1')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByLabel('Headers')).toHaveAttribute('aria-invalid', 'true')
  await page.getByLabel('Headers').fill('X-Frame-Options: DENY')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Port 8080')).toBeVisible()
  expect(await saved()).toMatchObject([{ port: 8080, headers: { 'X-Frame-Options': 'DENY' } }])

  await page.getByRole('button', { name: 'Change shop.example' }).click()
  await page.getByLabel('Port of the app').fill('')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('Port 8080')).toHaveCount(0)
  expect((await saved())[0].port ?? null).toBeNull()

  await page.getByRole('button', { name: 'Lead www.shop.example to shop.example' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toBeVisible()

  await page.getByRole('button', { name: 'Remove www.shop.example' }).click()
  await page.getByRole('button', { name: 'Remove domain' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toBeVisible()
  expect(await saved()).toHaveLength(2)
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
  await page.getByRole('button', { name: 'Add domain' }).click()
  await expect(page.getByText('This is an IP address')).toBeVisible()
  expect(sent).toEqual([])

  await page.getByLabel('Domain', { exact: true }).fill('https://Shop.example/cart')
  await page.getByRole('button', { name: 'Add domain' }).click()
  const row = page.getByRole('listitem').filter({ hasText: 'shop.example' }).first()
  await expect(row.getByText('Waiting for DNS')).toBeVisible()
  await expect(row.getByText('203.0.113.7', { exact: true })).toBeVisible()
  expect(sent[0]?.body).toEqual({ host: 'shop.example', redirect_to: null })
  await expect(row.getByText('podnest-team=1f0c', { exact: true })).toBeVisible()
  await expect(row.getByText('_podnest', { exact: true })).toBeVisible()
  await expect(row.getByRole('button', { name: 'Copy the value of the TXT record' })).toBeVisible()

  await row.getByText('It still does not work').click()
  await expect(row.getByText('dig +short A shop.example')).toBeVisible()

  await row.getByRole('button', { name: 'Lead www.shop.example to shop.example' }).click()
  await expect(page.getByText('Leads visitors to shop.example')).toBeVisible()

  for (const domain of domains) Object.assign(domain, { status: 'live', proof_record: null })
  await expect(page.getByText('Live', { exact: true })).toHaveCount(2, {
    timeout: 15_000,
  })
  await expect(page.getByText('Add this record')).toHaveCount(0)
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
      status: 'live',
      problem: 'blog.shop.example leads to 198.51.100.7, which is not this server.',
    },
  ])
  await page.goto(podnest.url + app.path)
  await expect(page.getByText('leads to 198.51.100.7')).toBeVisible()
  await page.getByRole('button', { name: 'Change blog.shop.example' }).click()
  await page.getByLabel('see this app').check()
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

test('the Cloudflare Tunnel is switched on and off', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/domains/tunnel`)
  await expect(page.getByText('Off', { exact: true })).toBeVisible()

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

  await page.getByLabel('I made a tunnel there myself.').check()
  await page.getByLabel('Tunnel token').fill('not a token')
  await page.getByRole('button', { name: 'Switch on' }).click()
  await page.getByRole('button', { name: 'Switch on' }).last().click()
  await expect(page.getByRole('alert')).toContainText('This is not the token of a tunnel.')

  await page.getByLabel('Podnest, with an API token.').check()
  await expect(page.getByRole('alert')).toHaveCount(0)
  await page.getByLabel('API token', { exact: true }).fill('a-secret-token')
  await page.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByRole('dialog')).toContainText('does not connect within 2 minutes')
  await page.getByRole('button', { name: 'Switch on' }).last().click()
  await expect(page.getByText('Connecting', { exact: true })).toBeVisible()
  await expect(page.getByText('Podnest looks after the tunnel')).toBeVisible()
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
  await expect(gate.getByText('everyone who knows an address')).toBeVisible()

  await gate.getByRole('button', { name: 'Switch the gate on' }).click()
  await expect(page.getByRole('dialog')).toContainText('up to an hour')
  await page.getByRole('button', { name: 'Cancel' }).click()
  expect(await isOn()).toBe(false)

  await gate.getByRole('button', { name: 'Switch the gate on' }).click()
  await page.getByRole('button', { name: 'Switch on', exact: true }).click()
  await expect(gate.getByText('only people of your team')).toBeVisible()
  expect(await isOn()).toBe(true)

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(gate.getByText('everyone who knows an address')).toBeVisible()
  expect(await isOn()).toBe(false)

  await gate.getByRole('button', { name: 'Switch the gate on' }).click()
  await page.getByRole('button', { name: 'Switch on', exact: true }).click()
  await gate.getByRole('button', { name: 'Switch the gate off' }).click()
  await page.getByRole('button', { name: 'Switch off', exact: true }).click()
  await expect(gate.getByText('everyone who knows an address')).toBeVisible()
  expect(await isOn()).toBe(false)
})
