import { expect, setUp, test } from './podnest.ts'

test('every kind of service shows what it used, and where to switch that on', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { Origin: podnest.url }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(api + path, { data, headers })
    expect(answer.ok(), await answer.text()).toBe(true)
    return answer.json()
  }
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const app = await post('/services', {
    environment_id,
    kind: 'app',
    name: 'Web',
    source: { kind: 'image', repo: 'nginx' },
    settings: { memory_mb: 512 },
  })
  const database = await post('/services', {
    environment_id,
    kind: 'database',
    name: 'Orders',
    database: { engine: 'postgres' },
  })
  const compose = 'services: { web: { image: "nginx:1.29" } }'
  const stack = await post('/compose', { environment_id, name: 'Stack', compose })

  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}`)
  const parts = page.getByRole('navigation', { name: 'Parts' })
  await parts.getByRole('link', { name: 'Usage' }).click()
  await expect(page.getByText('Usage is not measured')).toBeVisible()
  await page.getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByText('The first numbers come in about two minutes')).toBeVisible()

  // Installing a one-click service and measuring are the work of `engine`, which does not run here.
  const blog = {
    ...(await get(`/services/${stack.id}`)),
    id: 'svc_1',
    kind: 'template',
    name: 'Blog',
    settings: { template: 'blog' },
  }
  await page.route(/\/services\/svc_1$/, (route) => route.fulfill({ json: blog }))
  await page.route(/\/deploys\?.*svc_1/, (route) =>
    route.fulfill({ json: { items: [], next: null } }),
  )
  const MB = 1024 ** 2
  const MINUTE = 60_000
  const now = Date.now()
  const asked: (string | null)[] = []
  await page.route('**/services/*/usage/history?*', (route) => {
    asked.push(new URL(route.request().url()).searchParams.get('hours'))
    const step = (at: number, cpu_milli: number, mb: number) => ({
      at: now - at * MINUTE,
      cpu_milli,
      cpu_highest_milli: 2 * cpu_milli,
      memory_bytes: mb * MB,
      memory_highest_bytes: mb * MB,
      disk_bytes: 0,
      net_in_bytes: 720 * MB,
      net_out_bytes: 72 * MB,
    })
    const times = { from: now - 24 * 60 * MINUTE, to: now, step_ms: 12 * MINUTE }
    const items = [step(36, 250, 96), step(24, 750, 128), step(12, 500, 64)]
    return route.fulfill({ json: { on: true, ...times, items } })
  })
  for (const path of [
    `projects/${project.id}/apps/${app.id}`,
    `databases/${database.id}`,
    `compose/${stack.id}`,
    'templates/installed/svc_1',
  ]) {
    await page.goto(`${podnest.url}/${path}`)
    await parts.getByRole('link', { name: 'Usage' }).click()
    const cpu = page.getByRole('region', { name: 'CPU' })
    await expect(cpu.getByText('Busiest minute: 1.5 cores')).toBeVisible()
    await expect(page.getByRole('region', { name: 'Received' })).toContainText('2.1 GB in all')
  }

  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/usage`)
  await expect(page.getByRole('region', { name: 'Memory' })).toContainText('Limit: 512 MB')
  const line = page.getByRole('slider', { name: 'Received over time' })
  await expect(line).toHaveAttribute('aria-valuetext', /^1 MB\/s at /)
  const cpu = page.getByRole('slider', { name: 'CPU over time' })
  // Where nothing was measured, it says so.
  await cpu.hover({ position: { x: 20, y: 90 } })
  await expect(page.getByText('Not measured')).toBeVisible()
  await page.mouse.move(0, 0)
  await cpu.press('ArrowLeft')
  await expect(cpu).toHaveAttribute('aria-valuetext', /^0.75 cores at /)
  await page.getByRole('button', { name: 'Month' }).click()
  await expect.poll(() => asked).toContain('720')
})
