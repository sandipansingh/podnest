import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** Calls the API as the person who is signed in on the page. */
async function call(page: Page, method: string, path: string, body?: object) {
  const answer = await page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        body,
      })
      return { ok: answer.ok, text: await answer.text() }
    },
    [method, path, body && JSON.stringify(body)] as const,
  )
  expect(answer.ok, answer.text).toBe(true)
  return JSON.parse(answer.text)
}

async function shop(page: Page) {
  const me = await call(page, 'GET', '/me')
  const { id } = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const { items } = await call(page, 'GET', `/environments?project_id=${id}`)
  const app = async (name: string, source: object | null = { kind: 'image', repo: 'nginx' }) => {
    const new_app = { environment_id: items[0].id, kind: 'app', name, source }
    return (await call(page, 'POST', '/services', new_app)).id as string
  }
  return { id: id as string, environment: items[0].id as string, app }
}

const button = (page: Page) => page.getByRole('button', { name: 'Deploy all' })
const ask = (page: Page) => page.getByRole('dialog', { name: 'Deploy all in production' })
const row = (page: Page, name: string) => page.getByRole('row').filter({ hasText: name })

test('all apps of an environment are deployed at once, except those that cannot be', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const { id, app } = await shop(page)
  await app('Web')
  await page.goto(`${podnest.url}/projects/${id}`)
  await expect(row(page, 'Web')).toContainText('Not deployed')
  // One app has its own button.
  await expect(button(page)).toBeHidden()

  await app('Api')
  await app('Empty', null)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.reload()
  await expect(button(page)).toHaveCount(1)
  await page.setViewportSize({ width: 1280, height: 720 })
  await button(page).click()
  const names = ask(page).getByRole('region', { name: 'Not live yet' })
  await expect(names.getByRole('listitem')).toHaveText(['Web', 'Api'])
  await expect(ask(page).getByRole('list', { name: 'Good to know' })).toHaveText(
    '"Empty" is left out. Choose first where the code of this service comes from.',
  )
  await page.keyboard.press('Escape')
  await expect(ask(page)).toBeHidden()
  await expect(row(page, 'Web')).toContainText('Not deployed')

  await button(page).click()
  await ask(page).getByRole('button', { name: 'Deploy 2 apps' }).click()
  await expect(ask(page)).toBeHidden()
  for (const name of ['Web', 'Api']) await expect(row(page, name)).toContainText('Building')
  await expect(row(page, 'Empty')).toContainText('Not deployed')

  // Nothing is started twice.
  await button(page).click()
  await expect(ask(page)).toContainText('Nothing here can be deployed now.')
  await expect(ask(page)).toContainText('"Web" is left out. It is being deployed already.')
  await ask(page).getByRole('button', { name: 'Close' }).click()
  await expect(ask(page)).toBeHidden()
})

test('live apps are deployed again only if somebody asks for it', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, environment, app } = await shop(page)
  await app('Web')
  await app('Api')
  const sent: unknown[] = []
  // No engine runs here, so nothing ever goes live.
  await page.route(`**/api/v1/environments/${environment}/deploys*`, async (route) => {
    const look = route.request().url().includes('plan=true')
    if (!look) sent.push(route.request().postDataJSON())
    const after = { environment: 'production', deploys: ['Web'], deploys_again: ['Api'] }
    const change = { before: null, after, warnings: [] }
    const done = { started: [], skipped: [], audit_event_id: 'evt_1' }
    await route.fulfill({ json: look ? { plan_id: null, change } : done })
  })
  await page.goto(`${podnest.url}/projects/${id}`)
  await button(page).click()
  await ask(page).getByRole('button', { name: 'Deploy 1 app', exact: true }).click()
  await expect(ask(page)).toBeHidden()
  await button(page).click()
  await ask(page).getByLabel('Also deploy the 1 that is live already').check()
  await ask(page).getByRole('button', { name: 'Deploy 2 apps' }).click()
  await expect(ask(page)).toBeHidden()
  expect(sent).toEqual([{ only_not_live: true }, { only_not_live: false }])
})
