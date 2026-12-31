import type { Page } from '@playwright/test'
import { expect, type Podnest, setUp, test } from './podnest.ts'

type Answers = { app: Record<string, unknown>; pending: Record<string, unknown> }

/** Calls the real API as the person who is signed in. */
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

const hour = 3_600_000
const by = { actor_type: 'person', actor_id: 'usr_1', actor_name: 'Ada' }
const change = (kind: string, name: string, before: unknown, after: unknown, more = {}) => ({
  kind,
  name,
  change: before === null ? 'added' : after === null ? 'removed' : 'changed',
  before,
  after,
  secret: false,
  by: { ...by, at: Date.now() - 2 * hour },
  ...more,
})

const waiting = {
  live_deploy_id: 'dep_live',
  changes: [
    change('setting', 'memory_mb', 512, 1024),
    change('source', 'branch', 'main', 'release/2027-january-with-the-new-checkout'),
    change('env_var', 'STRIPE_KEY', null, null, { change: 'changed', secret: true }),
    change('env_var', 'SHOP_URL', 'https://old.shop.example', 'https://shop.example'),
    change('env_var', 'OLD_FLAG', 'yes', null, { by: null }),
    change('volume', 'Pictures', null, '/app/pictures'),
  ],
  hidden: 0,
  not_compared: [],
  complete: true,
  on_its_way: false,
}

/** Opens a real app that is saved on the server. What `engine` would do is a stand-in. */
async function openApp(page: Page, podnest: Podnest, answers: Answers): Promise<string> {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const app = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
    source: { kind: 'git', repo: 'https://example.com/shop.git', branch: 'main' },
  })
  await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
    const response = await route.fetch()
    const json = { ...(await response.json()), live_deploy_id: 'dep_live', ...answers.app }
    return route.fulfill({ response, json })
  })
  await page.route(/\/pending-changes$/, (route) => route.fulfill({ json: answers.pending }))
  const address = `/projects/${project.id}/apps/${app.id}`
  await page.goto(podnest.url + address)
  await expect(page.getByRole('heading', { name: 'my-shop' })).toBeVisible()
  return address
}

const box = (page: Page) => page.getByRole('region', { name: 'Changes that are not live' })

test('shows what waits, and deploys it', async ({ page, podnest }) => {
  const answers: Answers = { app: {}, pending: waiting }
  await openApp(page, podnest, answers)
  await expect(box(page)).toContainText('6 changes wait for the next deploy')
  await box(page).getByRole('button', { name: 'Show changes' }).focus()
  await page.keyboard.press('Enter')

  const window = page.getByRole('dialog', { name: '6 changes wait for the next deploy' })
  const row = (text: string) => window.getByRole('listitem').filter({ hasText: text })
  await expect(row('Memory in MB')).toContainText('512')
  await expect(row('Memory in MB')).toContainText('1024')
  await expect(row('Memory in MB')).toContainText('Ada, 2 hours ago')
  await expect(row('STRIPE_KEY')).toContainText('It is secret, so its value is not shown.')
  await expect(row('OLD_FLAG')).toContainText('Removed')
  await expect(row('Pictures')).toContainText('/app/pictures')
  await page.keyboard.press('Escape')
  await expect(window).toBeHidden()

  // This one is real: it starts a deploy and opens its page.
  await box(page).getByRole('button', { name: 'Deploy now' }).click()
  await expect(page).toHaveURL(/\/deploys\/dep_/)
})

test('takes no room when all is live, and says what it cannot know', async ({ page, podnest }) => {
  const answers: Answers = { app: {}, pending: { ...waiting, changes: [] } }
  const address = await openApp(page, podnest, answers)
  await expect(page.getByRole('link', { name: 'Overview' })).toBeVisible()
  await expect(box(page)).toBeHidden()

  answers.pending = { ...waiting, changes: [], hidden: 1, not_compared: ['DB'], complete: false }
  await page.goto(`${podnest.url}${address}/settings`)
  await expect(box(page)).toContainText('1 change waits for the next deploy')
  await box(page).getByRole('button', { name: 'Show changes' }).click()
  const window = page.getByRole('dialog')
  await expect(window).toContainText('1 more is not shown, because of your role.')
  await expect(window).toContainText('whether DB changed')
  await expect(window).toContainText('some changes may be missing here')
})

test('offers no deploy that would not help', async ({ page, podnest }) => {
  const answers: Answers = { app: {}, pending: { ...waiting, on_its_way: true } }
  const address = await openApp(page, podnest, answers)
  await expect(box(page)).toContainText('6 changes are on the way')
  await expect(box(page).getByRole('button', { name: 'Deploy now' })).toBeHidden()

  answers.app = { auto_deploy_paused_at: 1 }
  await page.reload()
  await expect(box(page)).toContainText('6 changes are not live')
  await expect(box(page).getByRole('button', { name: 'Deploy now' })).toBeHidden()
  await box(page).getByRole('link', { name: 'Open deploys' }).click()
  await expect(page).toHaveURL(`${podnest.url}${address}/deploys`)
})

test('fits on a phone', async ({ page, podnest }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await openApp(page, podnest, { app: {}, pending: waiting })
  await box(page).getByRole('button', { name: 'Show changes' }).click()
  const window = page.getByRole('dialog')
  // A long list opens at its top, with the buttons in sight.
  await expect(window.getByText('Memory in MB')).toBeInViewport()
  await expect(window.getByRole('button', { name: 'Deploy now' })).toBeInViewport()
  const over = () =>
    page.evaluate(() => {
      const open = document.querySelector('dialog[open]')!
      return [document.documentElement, open].some((one) => one.scrollWidth > one.clientWidth)
    })
  expect(await over()).toBe(false)
})
