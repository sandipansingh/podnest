import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const call = (page: Page, method: string, path: string, body?: object) =>
  page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        ...(body && { body: JSON.stringify(body) }),
      })
      if (!answer.ok) throw new Error(`${method} ${path}: ${await answer.text()}`)
      return answer.json()
    },
    [method, path, body] as const,
  )

test('a person closes a site, opens it again, and gives it own pages', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const team_id = me.teams[0].id
  const project = await call(page, 'POST', '/projects', {
    team_id,
    name: 'Shop',
  })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const app = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
  })
  const rules = () => call(page, 'GET', `/services/${app.id}/site-rules`)
  await page.goto(`${new URL(page.url()).origin}/projects/${project.id}/apps/${app.id}/rules`)

  await page.getByRole('button', { name: 'Set a password' }).click()
  await page.getByLabel('Name', { exact: true }).fill('guest')
  await page.getByRole('textbox', { name: 'Password' }).fill('short')
  await page.getByRole('button', { name: 'Save password' }).click()
  await expect(page.getByText('The password needs at least 8 characters.')).toBeVisible()
  await page.getByRole('textbox', { name: 'Password' }).fill('correct horse')
  await page.getByRole('button', { name: 'Save password' }).click()
  await expect(page.getByText('Visitors need the password of guest.')).toBeVisible()

  await page.getByRole('button', { name: 'Remove password' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Remove password' }).click()
  await expect(page.getByText('Everyone can open this app without a password.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Visitors need the password of guest.')).toBeVisible()

  await page.getByRole('button', { name: 'Start maintenance' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Start maintenance' }).click()
  await expect(page.getByText('Maintenance is on.')).toBeVisible()
  await page.getByRole('button', { name: 'End maintenance' }).click()
  await expect(page.getByRole('button', { name: 'Start maintenance' })).toBeVisible()

  await page.getByLabel('Keep out').fill('nonsense')
  await page.getByRole('button', { name: 'Save addresses' }).click()
  await expect(page.getByText('"nonsense" is not an IP address.')).toBeVisible()
  await page.getByLabel('Keep out').fill('10.1.2.3/8')
  await page.getByRole('button', { name: 'Save addresses' }).click()
  await expect(page.getByLabel('Keep out')).toHaveValue('10.0.0.0/8')

  await page.getByRole('button', { name: 'Add redirect' }).click()
  const first = page.getByRole('listitem', { name: 'Redirect 1' })
  await expect(first.getByLabel('From')).toBeFocused()
  await first.getByLabel('From').fill('/blog/*')
  await first.getByLabel('To').fill('/blog/new')
  await page.getByRole('button', { name: 'Save redirects' }).click()
  await expect(page.getByText('leads visitors round in a circle.')).toBeVisible()
  await first.getByLabel('To').fill('https://blog.shop.test/*')
  await first.getByLabel('For good').check()
  await page.getByRole('button', { name: 'Add redirect' }).click()
  const second = page.getByRole('listitem', { name: 'Redirect 2' })
  await second.getByLabel('From').fill('/blog/team/')
  await second.getByLabel('To').fill('/team')
  await page.getByRole('button', { name: 'Move redirect 2 up' }).click()
  await page.getByRole('button', { name: 'Save redirects' }).click()
  const team = { from: '/blog/team', to: '/team', permanent: false }
  const blog = { from: '/blog/*', to: 'https://blog.shop.test/*', permanent: true }
  await expect.poll(async () => (await rules()).redirects).toEqual([team, blog])
  await expect(first.getByLabel('From')).toHaveValue('/blog/team')
  await page.getByRole('button', { name: 'Remove redirect 1' }).click()
  await page.getByRole('button', { name: 'Save redirects' }).click()
  await expect.poll(async () => (await rules()).redirects).toEqual([blog])

  await page.getByLabel('Block bots that collect pages for AI').check()
  await page.getByLabel('Other bots to block').fill('Mozilla')
  await page.getByRole('button', { name: 'Save bots' }).click()
  await expect(page.getByText('would keep out people with a browser')).toBeVisible()
  await page.getByLabel('Other bots to block').fill('AhrefsBot')
  await page.getByLabel('Closed paths').fill('/admin/*')
  await page.getByRole('button', { name: 'Save bots' }).click()
  const bots = { ai: true, probes: false, names: ['AhrefsBot'], paths: ['/admin'] }
  await expect.poll(async () => (await rules()).bots).toEqual(bots)
  await expect(page.getByLabel('Closed paths')).toHaveValue('/admin')

  await page.getByRole('button', { name: 'Turn on compression' }).click()
  await expect(page.getByText('HTML, CSS, JSON and other texts are sent compressed.')).toBeVisible()
  expect((await rules()).compress).toBe(true)
  await page.getByRole('button', { name: 'Turn off compression' }).click()
  await expect(page.getByRole('button', { name: 'Turn on compression' })).toBeVisible()

  await page.getByRole('button', { name: 'Let search engines list it' }).click()
  await expect(page.getByText('Search engines may list the free address')).toBeVisible()
  expect((await rules()).searchable).toBe(true)
  await page.getByRole('button', { name: 'Keep the free address out' }).click()
  await expect(page.getByRole('button', { name: 'Let search engines list it' })).toBeVisible()

  await page.getByLabel('One header per line').fill('X-Frame-Options: DENY')
  await page.getByRole('button', { name: 'Save headers' }).click()
  await expect.poll(async () => (await rules()).headers).toEqual({ 'X-Frame-Options': 'DENY' })

  await page.getByLabel('Page', { exact: true }).selectOption('404')
  await page.getByLabel('HTML').fill('<h1>Gone</h1>')
  await page.getByRole('button', { name: 'Save page' }).click()
  await expect.poll(async () => (await rules()).pages).toEqual({ '404': '<h1>Gone</h1>' })
})

test('a person adds an own certificate and a domain uses it', async ({ page, podnest }, info) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const team_id = me.teams[0].id
  const project = await call(page, 'POST', '/projects', { team_id, name: 'Shop' })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  const app = await call(page, 'POST', '/services', {
    environment_id,
    kind: 'app',
    name: 'my-shop',
  })
  await call(page, 'POST', `/services/${app.id}/domains`, { host: 'www.shop.test' })
  const chosen = async () =>
    (await call(page, 'GET', `/services/${app.id}/domains`)).items[0].certificate_id
  await page.goto(`${new URL(page.url()).origin}/projects/${project.id}/apps/${app.id}/rules`)

  const file = (name: string) => info.outputPath(name)
  const [chain, key] = [file('chain.pem'), file('key.pem')]
  const kind = ['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes']
  const names = ['-subj', '/CN=shop', '-addext', 'subjectAltName=DNS:*.shop.test']
  const files = ['-keyout', key, '-out', chain, '-days', '90']
  execFileSync('openssl', ['req', '-x509', ...kind, ...names, ...files], { stdio: 'ignore' })

  await page.getByRole('button', { name: 'Add certificate' }).click()
  await page.getByLabel('Name of the certificate').fill('Company')
  await page.getByLabel('Certificate', { exact: true }).fill(readFileSync(chain, 'utf8'))
  await page.getByLabel('Private key').fill('nonsense')
  await page.getByRole('button', { name: 'Save certificate' }).click()
  await expect(page.getByText('This is not a private key.')).toBeVisible()
  await page.getByLabel('Private key').fill(readFileSync(key, 'utf8'))
  await page.getByRole('button', { name: 'Save certificate' }).click()
  await expect(page.getByText('For *.shop.test. Ends on')).toBeVisible()

  await page.getByLabel('Certificate of www.shop.test').selectOption('Company')
  await expect.poll(chosen).toMatch(/^crt_/)
  await expect(page.getByRole('button', { name: 'Remove Company' })).toBeHidden()
  await page.getByLabel('Certificate of www.shop.test').selectOption('From Podnest')
  await expect.poll(chosen).toBeNull()
  await page.getByRole('button', { name: 'Remove Company' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Remove certificate' }).click()
  await expect(page.getByText('For *.shop.test. Ends on')).toBeHidden()
})
