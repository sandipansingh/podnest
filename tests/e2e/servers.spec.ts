import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

async function addServer(page: Page, name = 'Berlin', host = '203.0.113.7') {
  await page.goto(new URL('/servers', page.url()).href)
  await page.getByRole('link', { name: 'Add server' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByLabel('Address', { exact: true }).fill(host)
  await page.getByRole('button', { name: 'Add server' }).click()
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible()
}

test('a server is added over SSH, checked, changed, removed and brought back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await addServer(page)
  await expect(page.getByText('root@203.0.113.7')).toBeVisible()
  await expect(page.getByText('Not checked yet')).toBeVisible()
  await expect(page.getByText(/mkdir -p ~\/\.ssh && echo 'ssh-ed25519 /)).toBeVisible()

  await page.getByLabel('SSH port').fill('2222')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('root@203.0.113.7:2222')).toBeVisible()

  // Only `web` runs in this test, so the check stays in the queue.
  await page.getByRole('button', { name: 'Check server' }).click()
  await expect(page.getByText('Checking', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Check server' })).toBeDisabled()

  await page.getByRole('button', { name: 'Remove server' }).click()
  const question = page.getByRole('dialog', { name: 'Remove the server Berlin?' })
  await question.getByRole('button', { name: 'Remove server' }).click()
  await expect(page.getByRole('heading', { name: 'Servers', level: 1 })).toBeVisible()
  await expect(page.getByRole('link', { name: /Berlin/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('link', { name: /Berlin/ })).toBeVisible()
})

test('wrong values of a new server are shown at their field', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Servers' }).click()
  await page.getByRole('link', { name: 'Add server' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Berlin')
  await page.getByLabel('Address', { exact: true }).fill('http://example.com')
  await page.getByRole('button', { name: 'Add server' }).click()
  await expect(page.getByText(/Use an IP address or a name/)).toBeVisible()

  await page.getByLabel('Address', { exact: true }).fill('203.0.113.7')
  await page.getByRole('radio', { name: 'With a key that the server already accepts' }).check()
  await page.getByLabel('Private key').fill('not a key')
  await page.getByRole('button', { name: 'Add server' }).click()
  await expect(page.getByLabel('Private key')).toHaveAttribute('aria-invalid', 'true')
})

test('the server Podnest runs on can only be renamed', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Servers' }).click()
  await page.getByRole('link', { name: /Podnest runs here/ }).click()
  await expect(page.getByText('Podnest runs here')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Remove server' })).toHaveCount(0)
  await expect(page.getByLabel('Address', { exact: true })).toHaveCount(0)
  await page.getByLabel('Name', { exact: true }).fill('Home')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('heading', { name: 'Home', level: 1 })).toBeVisible()
})

test('a new key is only trusted after a clear question', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await addServer(page)
  // Podnest knows a key only after `engine` has connected, which does not run here.
  await page.route('**/api/v1/servers/srv_*', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback()
    const answer = await route.fetch()
    const problem = 'The server at 203.0.113.7 now shows another key than before.'
    const json = { ...(await answer.json()), fingerprint: 'SHA256:old', status: 'offline', problem }
    await route.fulfill({ response: answer, json })
  })
  let checks = 0
  page.on('request', (request) => {
    if (request.url().endsWith('/check')) checks += 1
  })
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('another key than before')
  await page.getByText('This server was installed again').click()

  const fingerprint = page.getByLabel('Fingerprint of the new key')
  const trust = page.getByRole('button', { name: 'Trust new key' })
  const question = page.getByRole('dialog', { name: 'Trust the new key of Berlin?' })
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
  await page.getByRole('link', { name: 'Servers' }).last().click()
  await expect(page.getByRole('link', { name: /Berlin/ })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Add server' })).toHaveCount(0)
})

test('a server shows what it uses, or where to switch that on', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const [server] = (await (await page.request.get(`${podnest.url}/api/v1/servers`)).json()).items
  await page.goto(`${podnest.url}/servers/${server.id}`)
  const usage = page.getByRole('region', { name: 'Usage' })
  await expect(usage.getByText('Nothing was measured yet.')).toBeVisible()
  await expect(usage.getByRole('link', { name: 'site checks and usage' })).toBeVisible()

  // Only `engine` measures, and it does not run here.
  const sample = { memory_bytes: 2 * 1024 ** 3, disk_bytes: 20 * 1024 ** 3, net_in: 0, net_out: 0 }
  const items = [
    { ...sample, at: Date.now(), cpu_milli: 350 },
    { ...sample, at: Date.now() - 60_000, cpu_milli: 1800 },
  ]
  await page.route('**/usage', (route) => route.fulfill({ json: { items, next: null } }))
  await page.reload()
  await expect(usage.getByRole('row', { name: 'CPU 0.35 cores 1.8 cores' })).toBeVisible()
  await expect(usage.getByRole('row', { name: 'Memory 2 GB 2 GB' })).toBeVisible()
})
