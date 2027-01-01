import { createHash } from 'node:crypto'
import { expect, openSettings, setUp, signIn, test } from './podnest.ts'

// Sign-in with an AI app works only where the dashboard has a domain. `web` also calls itself, so it
// has to know its port.
test.use({ domain: 'deploy.example.com', port: '4831' })
test.describe.configure({ mode: 'serial' })

const back = 'https://ai.example/back'
const verifier = 'a-long-enough-verifier-that-only-the-ai-app-knows'

test('a person lets an AI app from elsewhere in, and refuses another time', async ({
  page,
  podnest,
}) => {
  await page.route('https://ai.example/**', (route) => route.fulfill({ body: 'Back in the AI app' }))
  await setUp(page, podnest)
  await openSettings(page, 'AI tools')
  await page.getByRole('button', { name: 'Switch the address for AI apps on' }).click()
  await expect(page.getByText('https://deploy.example.com/mcp')).toBeVisible()
  await expect(page.getByText(/keys that AI apps got still work/)).toBeVisible()

  // It tries to look like another one, by turning the text after its name around.
  const client = { client_name: 'Cloud\u202e AI', redirect_uris: [back] }
  const made = await page.request.post(`${podnest.url}/mcp/register`, { data: client })
  const { client_id } = await made.json()
  const question = new URLSearchParams({
    response_type: 'code',
    client_id,
    redirect_uri: back,
    state: '12345678901234567890',
    code_challenge: createHash('sha256').update(verifier).digest('base64url'),
    code_challenge_method: 'S256',
    resource: 'https://deploy.example.com/mcp',
  })
  const start = `${podnest.url}/mcp/authorize?${question}`

  // Whoever is not signed in does that first, and comes back to the question.
  await page.context().clearCookies()
  await page.goto(start)
  await signIn(page)
  await expect(page.getByText('Cloud AI', { exact: true })).toBeVisible()
  await expect(page.getByText('ai.example', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Refuse' }).click()
  await expect(page.getByText('Back in the AI app')).toBeVisible()
  expect(new URL(page.url()).searchParams.get('error')).toBe('access_denied')

  await page.goto(start)
  await page.getByRole('button', { name: 'Let it in' }).click()
  await expect(page.getByText('Give the key at least one permission.')).toBeVisible()
  await page.getByLabel('Everything', { exact: true }).check()
  await page.getByRole('button', { name: 'Let it in' }).click()
  await expect(page.getByText('Back in the AI app')).toBeVisible()
  const answer = new URL(page.url()).searchParams
  expect(answer.get('state')).toBe('12345678901234567890')

  const form = {
    grant_type: 'authorization_code',
    code: answer.get('code')!,
    client_id,
    redirect_uri: back,
    code_verifier: verifier,
  }
  const token = await fetch(`${podnest.url}/mcp/token`, {
    method: 'POST',
    body: new URLSearchParams(form),
  })
  const { access_token } = await token.json()
  const tools = await fetch(`${podnest.url}/mcp`, {
    method: 'POST',
    headers: {
      authorization: `Bearer ${access_token}`,
      accept: 'application/json, text/event-stream',
      'content-type': 'application/json',
    },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list' }),
  })
  expect(await tools.text()).toContain('make_change')

  await page.goto(`${podnest.url}/api-keys`)
  await expect(page.getByRole('row', { name: /Cloud AI/ })).toContainText('For an AI')
})

test('the page explains itself while it is off', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/connect-ai`)
  await expect(page.getByText('Start in the AI app, not here.')).toBeVisible()
  await page.goto(`${podnest.url}/connect-ai?ask=eA`)
  await expect(page.getByText(/cannot sign in here/)).toBeVisible()
})
