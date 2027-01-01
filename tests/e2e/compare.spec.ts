import { expect, setUp, test } from './podnest.ts'

test('two environments are compared, without a secret', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${podnest.url}/api/v1${path}`, {
      data,
      headers: { Origin: podnest.url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) =>
    (await page.request.get(`${podnest.url}/api/v1${path}`)).json()
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const tab = page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name: 'Compare' })

  // With one environment there is nothing to compare.
  await page.goto(`${podnest.url}/projects/${project.id}`)
  await expect(page.getByRole('link', { name: 'production' })).toBeVisible()
  await expect(tab).toHaveCount(0)

  const production = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const staging = (await post('/environments', { project_id: project.id, name: 'staging' })).id
  for (const [environment_id, memory_mb] of [
    [production, 512],
    [staging, 256],
  ]) {
    const app = await post('/services', {
      environment_id,
      kind: 'app',
      name: 'Web',
      source: { kind: 'git', repo: 'https://git.example/shop.git' },
      settings: { memory_mb },
    })
    await post(`/services/${app.id}/env-vars`, { name: 'API_KEY', value: 'hunter2', secret: true })
    if (environment_id === production) {
      await post(`/services/${app.id}/env-vars`, { name: 'MODE', value: 'live', secret: false })
    }
  }
  await post('/services', { environment_id: staging, kind: 'app', name: 'Trial' })

  await page.reload()
  await tab.click()
  await expect(page.getByLabel('Compare', { exact: true })).toHaveValue(production)
  await expect(page.getByLabel('With', { exact: true })).toHaveValue(staging)
  const only = page.getByRole('region', { name: 'Only in staging' })
  await expect(only.getByRole('link', { name: 'Trial' })).toBeVisible()
  const web = page.getByRole('region', { name: 'Web', exact: true })
  await expect(web.getByRole('listitem')).toHaveText([
    'Memory in MBproduction512staging256',
    'MODE · Env varOnly in production',
  ])
  await expect(web).toContainText(
    'In both, but not compared, because it can hold a secret: API_KEY.',
  )
  await expect(page.locator('main')).not.toContainText('hunter2')

  // The other way around.
  await page.getByLabel('Compare', { exact: true }).selectOption('staging')
  await expect(page.getByLabel('With', { exact: true })).toHaveValue(production)
  await expect(web.getByRole('listitem').first()).toHaveText('Memory in MBstaging256production512')
  await web.getByRole('link', { name: 'production' }).click()
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
})
