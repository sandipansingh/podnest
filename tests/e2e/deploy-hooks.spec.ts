import { expect, setUp, test } from './podnest.ts'

test('a secret address starts a deploy, until it is deleted', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { url } = podnest
  const post = async (path: string, data?: unknown) => {
    const answer = await page.request.post(`${url}/api/v1${path}`, {
      data,
      headers: { Origin: url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(`${url}/api/v1${path}`)).json()
  const me = await get('/me')
  const project = await post('/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await get(`/environments?project_id=${project.id}`)
  const app = await post('/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'Web',
    source: { kind: 'git', repo: 'https://github.com/acme/web' },
  })
  const deploys = async () => (await get(`/deploys?service_id=${app.id}`)).items.length

  await page.goto(`${url}/projects/${project.id}/apps/${app.id}/settings`)
  const part = page.getByRole('region', { name: 'Deploy hooks' })
  await expect(part.getByText('This app has no deploy hooks yet.')).toBeVisible()
  await part.getByLabel('Name of the new deploy hook').fill('Blog')
  await part.getByRole('button', { name: 'Create deploy hook' }).click()
  const made = page.getByLabel('Address', { exact: true })
  await expect(made).toHaveValue(/\/api\/v1\/hooks\/deploy\/.+/)
  const address = await made.inputValue()
  expect(address.startsWith(url)).toBe(true)
  await expect(part.getByLabel('Name of the new deploy hook')).toHaveValue('')
  await expect(part.getByText('Never used')).toBeVisible()

  const before = await deploys()
  // As another program does it, without being signed in.
  expect((await fetch(address, { method: 'POST' })).status).toBe(200)
  expect(await deploys()).toBe(before + 1)

  await page.reload()
  await expect(part.getByText('Last used')).toBeVisible()
  await expect(made).toHaveCount(0)

  await part.getByRole('button', { name: 'Delete the deploy hook Blog' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete deploy hook' }).click()
  await expect(part.getByText('This app has no deploy hooks yet.')).toBeVisible()
  expect((await fetch(address, { method: 'POST' })).status).toBe(404)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(part.getByText('Blog')).toBeVisible()
  expect((await fetch(address, { method: 'POST' })).status).toBe(200)
})
