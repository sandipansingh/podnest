import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'
import { networkInterfaces } from 'node:os'
import { expect, setUp, test } from './podnest.ts'

// The tools of the assistant reach `web` over the network, so its port must be known before. Tests
// run side by side, so each has its own.
const [one, two, three] = ['38417', '38418', '38419']

/** Podnest never connects to its own machine at 127.0.0.1, so the stand-in needs a private one. */
const own = Object.values(networkInterfaces())
  .flat()
  .find(
    (one) => one?.family === 'IPv4' && /^(10|192\.168|172\.(1[6-9]|2\d|3[01]))\./.test(one.address),
  )

type Message = { role: string; content: string | null; tool_calls?: object[] }

/** Plays the AI provider. `answer` decides from the conversation so far. */
async function provider(answer: (messages: Message[]) => object | undefined): Promise<Server> {
  const server = createServer(async (request, response) => {
    let body = ''
    for await (const part of request) body += part
    const message = answer(JSON.parse(body).messages)
    // Without an answer it thinks for ever.
    if (!message) return
    response.setHeader('content-type', 'application/json')
    response.end(JSON.stringify({ choices: [{ message }] }))
  })
  await new Promise<void>((done) => server.listen(0, own!.address, done))
  return server
}

const uses = (operation: string, rest: object = {}) => ({
  role: 'assistant',
  content: null,
  tool_calls: [
    {
      id: 'call_1',
      type: 'function',
      function: {
        name: operation.startsWith('GET') ? 'read' : 'make_change',
        arguments: JSON.stringify({ operation, ...rest }),
      },
    },
  ],
})

test.describe(() => {
  test.use({ port: one })
  test('an owner switches the assistant on, asks, and approves what it wants to do', async ({
    page,
    podnest,
  }) => {
    test.skip(!own, 'this machine has no private address')
    let id = ''
    const server = await provider((messages) => {
      const last = messages.at(-1)!
      if (last.role === 'user') return uses('GET /projects')
      if (!last.content?.includes('approve')) {
        return uses('DELETE /projects/{id}', { path: { id } })
      }
      return { role: 'assistant', content: 'It waits for you. <img src="https://evil.example/x">' }
    })
    try {
      await setUp(page, podnest)
      await page.getByRole('button', { name: 'New project' }).click()
      await page.getByLabel('Name', { exact: true }).fill('My Shop')
      await page.getByRole('button', { name: 'Create project' }).click()
      await expect(page.getByRole('heading', { name: 'My Shop', level: 1 })).toBeVisible()
      id = page.url().split('/').at(-1)!

      await page.getByRole('link', { name: 'Assistant' }).click()
      await expect(page.getByText('The assistant is off.')).toBeVisible()
      await expect(page.getByText('Experimental:')).toBeVisible()
      await page
        .getByLabel('Address')
        .fill(`http://${own!.address}:${(server.address() as AddressInfo).port}/v1`)
      await page.getByLabel('Model').fill('some-model')
      await page.getByLabel('Key').fill('sk-secret')
      await page.getByRole('button', { name: 'Switch on' }).click()

      const question = page.getByLabel('Your question')
      await expect(page.getByText('Experimental:')).toBeVisible()
      await question.fill('Please delete my shop')
      await question.press('Enter')
      const talk = page.getByRole('list', { name: 'Conversation' })
      await expect(talk.getByText('Please delete my shop')).toBeVisible()
      // The model's text stays text.
      await expect(talk.getByText('It waits for you. <img src')).toBeVisible()
      await expect(talk.getByText('Read: GET /projects')).toBeVisible()
      await talk.getByRole('link', { name: 'Look at it and decide' }).click()
      await expect(page.getByRole('heading', { name: 'Project deleted', level: 1 })).toBeVisible()
      await expect(page.getByRole('main').getByText('My Shop').first()).toBeVisible()

      await page.goto(`${podnest.url}/assistant`)
      await page.getByRole('button', { name: 'Switch off' }).click()
      await page.getByRole('dialog').getByRole('button', { name: 'Switch off' }).click()
      await expect(page.getByText('The assistant is off.')).toBeVisible()
    } finally {
      server.closeAllConnections()
      server.close()
    }
  })
})

test.describe(() => {
  test.use({ port: two })
  test('a question can be stopped, and stays to be asked again', async ({ page, podnest }) => {
    test.skip(!own, 'this machine has no private address')
    const server = await provider(() => undefined)
    try {
      await setUp(page, podnest)
      const port = (server.address() as AddressInfo).port
      const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
      const saved = await page.request.put(`${podnest.url}/api/v1/assistant`, {
        headers: { origin: podnest.url },
        data: {
          team_id: me.teams[0].id,
          url: `http://${own!.address}:${port}/v1`,
          model: 'm',
          key: 'k',
        },
      })
      expect(saved.status()).toBe(200)
      await page.getByRole('link', { name: 'Assistant' }).click()
      // An idea only fills in the question: nothing goes out before a click on Ask.
      await page.getByRole('list', { name: 'Ideas' }).getByRole('button').first().click()
      await expect(page.getByLabel('Your question')).toHaveValue(/deploy/)
      await expect(page.getByLabel('Your question')).toBeFocused()
      await expect(page.getByText('Working on it.')).toBeHidden()
      await page.getByLabel('Your question').fill('Hello?')
      await page.getByRole('button', { name: 'Ask' }).click()
      await expect(page.getByText('Working on it.')).toBeVisible()
      await page.getByRole('button', { name: 'Stop' }).click()
      await expect(page.getByRole('alert')).toContainText('Stopped.')
      await expect(page.getByLabel('Your question')).toHaveValue('Hello?')
    } finally {
      server.closeAllConnections()
      server.close()
    }
  })
})

test.describe(() => {
  test.use({ port: three })
  test('an account saved under Connections needs no second key', async ({ page, podnest }) => {
    test.skip(!own, 'this machine has no private address')
    const keys: (string | undefined)[] = []
    const server = createServer((request, response) => {
      keys.push(request.headers.authorization)
      const models = { data: [{ id: 'model-large' }] }
      const answer = { choices: [{ message: { role: 'assistant', content: 'All is well.' } }] }
      request.resume().on('end', () => {
        response.setHeader('content-type', 'application/json')
        response.end(JSON.stringify(request.url === '/v1/models' ? models : answer))
      })
    })
    await new Promise<void>((done) => server.listen(0, own!.address, done))
    try {
      await setUp(page, podnest)
      const url = `http://${own!.address}:${(server.address() as AddressInfo).port}/v1`
      const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
      const saved = await page.request.post(`${podnest.url}/api/v1/connections`, {
        headers: { origin: podnest.url },
        data: {
          team_id: me.teams[0].id,
          kind: 'ai',
          provider: 'compatible',
          name: 'Our AI',
          settings: { url, api_key: 'only-once' },
        },
      })
      expect(saved.status()).toBe(200)

      await page.getByRole('link', { name: 'Assistant' }).click()
      await expect(page.getByLabel('Account')).toHaveValue(/^con_/)
      await expect(page.getByLabel('Key')).toBeHidden()
      await page.getByLabel('Model').click()
      await expect(page.getByRole('option', { name: 'model-large' })).toBeVisible()
      await page.getByLabel('Account').selectOption('Another one')
      await expect(page.getByLabel('Key')).toBeVisible()
      await page.getByLabel('Account').selectOption('Our AI')
      await page.getByLabel('Model').fill('model-large')
      await page.getByRole('button', { name: 'Switch on' }).click()
      const uses = page.getByRole('complementary', { name: 'What it uses' })
      await expect(uses).toContainText('Our AI')
      await expect(uses).toContainText(url)
      await page.getByLabel('Your question').fill('Hello?')
      await page.getByRole('button', { name: 'Ask' }).click()
      await expect(page.getByText('All is well.')).toBeVisible()
      expect(new Set(keys)).toEqual(new Set(['Bearer only-once']))
    } finally {
      server.closeAllConnections()
      server.close()
    }
  })
})
