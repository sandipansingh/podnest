import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

type Updates = { mode: string; state: string; [name: string]: unknown }

/** An app made through the real API. What the registry said is made up: there is no `engine` here. */
async function makeApp(page: Page, url: string, source: object) {
  const headers = { Origin: url }
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${url}/api/v1${path}`, { data, headers })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(`${url}/api/v1${path}`)).json()
  const me = await get('/me')
  const project = await post('/projects', { team_id: me.teams[0].id, name: 'Online shop' })
  const environments = await get(`/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  const app = await post('/services', { environment_id, kind: 'app', name: 'Blog', source })
  const seen: Partial<Updates> = {}
  await page.route(`**/api/v1/services/${app.id}/image-updates**`, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const answer = await route.fetch()
    return route.fulfill({ json: { ...(await answer.json()), ...seen } })
  })
  return { base: `${url}/projects/${project.id}/apps/${app.id}`, seen }
}

test('an app is told to update by itself, and undo takes it back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { base } = await makeApp(page, podnest.url, { kind: 'image', repo: 'ghost:6' })
  await page.goto(base)
  await page.getByRole('link', { name: 'Updates' }).click()
  await expect(page.getByText('Not watched')).toBeVisible()
  const save = page.getByRole('button', { name: 'Save' })
  await expect(save).toBeDisabled()

  await page.getByRole('radio', { name: 'Update by itself' }).check()
  await page.getByLabel('Hour').selectOption('04:00')
  await page.getByLabel('Time zone').selectOption('Asia/Kolkata')
  await save.click()
  const window = page.getByRole('dialog')
  await expect(window).toContainText('Whoever publishes the image decides what runs')
  await window.getByRole('button', { name: 'Update by itself' }).click()
  await expect(page.getByText('The choice was saved.')).toBeVisible()
  await expect(page.getByText('Nothing is live yet.')).toBeVisible()
  await page.reload()
  await expect(page.getByRole('radio', { name: 'Update by itself' })).toBeChecked()
  await expect(page.getByLabel('Hour')).toHaveValue('4')

  await page.getByRole('radio', { name: 'Tell the team' }).check()
  await save.click()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('radio', { name: 'Update by itself' })).toBeChecked()
})

test('a newer version shows, with the button for it', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { base, seen } = await makeApp(page, podnest.url, { kind: 'image', repo: 'ghost:6' })
  Object.assign(seen, {
    mode: 'tell',
    state: 'newer',
    image: 'ghost:6',
    looked_at: Date.now() - 60_000,
  })
  await page.goto(`${base}/updates`)
  await expect(page.getByText('Newer version', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Update now' }).click()
  await expect(page).toHaveURL(/\/deploys\/dep_/)
})

test('an app from code has no such page', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { base } = await makeApp(page, podnest.url, { kind: 'github', repo: 'someone/shop' })
  await page.goto(base)
  await expect(page.getByRole('link', { name: 'Logs' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Updates' })).toHaveCount(0)
})
