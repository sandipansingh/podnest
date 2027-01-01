import { expect, setUp, test } from './podnest.ts'

test('a person finds the deploys of one project, and those that run', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${api}${path}`, {
      data,
      headers: { Origin: podnest.url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(`${api}${path}`)).json()
  const me = await get('/me')
  for (const name of ['Shop', 'Blog']) {
    const project = await post('/projects', { team_id: me.teams[0].id, name })
    const environments = await get(`/environments?project_id=${project.id}`)
    const app = await post('/services', {
      environment_id: environments.items[0].id,
      kind: 'app',
      name: `${name} app`,
      source: { kind: 'git', repo: 'https://git.example/shop.git' },
    })
    const deploy = await post(`/services/${app.id}/deploys`, {})
    if (name === 'Shop') await post(`/deploys/${deploy.id}/cancel`, {})
  }

  await page.goto(`${podnest.url}/deploys`)
  const [shop, blog] = ['Shop app', 'Blog app'].map((name) => page.getByRole('link', { name }))
  await expect(shop!).toBeVisible()
  await expect(blog!).toBeVisible()
  const filters = page.getByRole('search', { name: 'Filter the deploys' })
  // There is only one server.
  await expect(filters.getByLabel('Server')).toHaveCount(0)

  await filters.getByLabel('Project').selectOption('Shop')
  await expect(blog!).toBeHidden()
  await expect(shop!).toBeVisible()
  await filters.getByLabel('State').selectOption('In progress')
  await expect(page.getByText('No deploys fit these filters.')).toBeVisible()
  await filters.getByLabel('Project').selectOption('All projects')
  await expect(blog!).toBeVisible()
  await expect(shop!).toBeHidden()

  // They are still there after looking at a deploy.
  await blog!.click()
  await expect(page.getByRole('heading', { name: 'Deploy 1' })).toBeVisible()
  await page.goBack()
  await expect(filters.getByLabel('State')).toHaveValue('running')
  await expect(blog!).toBeVisible()
  await expect(shop!).toBeHidden()
  await filters.getByRole('button', { name: 'Clear' }).click()
  await expect(shop!).toBeVisible()
  await expect(page).toHaveURL(`${podnest.url}/deploys`)
})
