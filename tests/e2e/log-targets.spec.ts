import { expect, setUp, test } from './podnest.ts'

test.beforeEach(({ page }) => {
  page.on('console', (message) => {
    const expected = /Failed to load resource/.test(message.text())
    expect.soft(message.type() === 'error' && !expected, message.text()).toBe(false)
  })
  page.on('pageerror', (error) => expect.soft(error, String(error)).toBeUndefined())
})

test('an app sends its log to a target', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { origin: podnest.url }
  const send = async (path: string, data: object) => {
    const answer = await page.request.post(api + path, { data, headers })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const me = await get('/me')
  const project = await send('/projects', { team_id: me.teams[0].id, name: 'My Shop' })
  const { items } = await get(`/environments?project_id=${project.id}`)
  const app = await send('/services', {
    environment_id: items[0].id,
    name: 'Shop',
    kind: 'app',
    source: { kind: 'image', repo: 'nginx' },
  })
  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/logs`)
  const choose = page.getByRole('button', { name: 'Choose log services' })
  await choose.click()
  await expect(page.getByRole('link', { name: 'Add one under Connections' })).toBeVisible()
  for (const [kind, provider, name, settings] of [
    ['logs', 'loki', 'Our Loki', { url: 'https://loki.example.com' }],
    ['git', 'gitea', 'Our Gitea', { url: 'https://git.example.com', token: 'x' }],
  ]) {
    await send('/connections', { team_id: me.teams[0].id, kind, provider, name, settings })
  }
  await page.reload()
  const targets = page.getByRole('region', { name: 'Copied to' })
  await expect(targets.getByText('Nowhere.')).toBeVisible()
  await choose.click()
  await expect(targets.getByLabel('Our Gitea')).toHaveCount(0)
  await targets.getByLabel('Our Loki').check()
  await targets.getByRole('button', { name: 'Save' }).click()
  await expect(targets.getByRole('listitem')).toHaveText(/Our Loki\s*Not used yet/)
  await page.reload()
  await expect(targets.getByRole('listitem')).toHaveCount(1)
  await choose.click()
  await targets.getByLabel('Our Loki').uncheck()
  await targets.getByRole('button', { name: 'Save' }).click()
  await expect(targets.getByText('Nowhere.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(targets.getByRole('listitem')).toHaveCount(1)
})
