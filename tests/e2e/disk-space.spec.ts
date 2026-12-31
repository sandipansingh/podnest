import { expect, setUp, test } from './podnest.ts'

test('a person chooses what happens when an app fills the disk', async ({ page, podnest }) => {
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
  })
  const saved = async () => (await get(`/services/${app.id}/disk`)).watched

  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/usage`)
  const box = page.getByRole('region', { name: 'Disk space' })
  await expect(box.getByText('Podnest does not count the files of this app')).toBeVisible()
  await box.getByRole('button', { name: 'Measure disk space' }).click()
  await expect(box.getByText('The first numbers come in a few minutes')).toBeVisible()
  expect(await saved()).toEqual({ alert_mb: null, stop_app: false })

  const size = box.getByLabel('Size in GB')
  await size.fill('ten')
  await box.getByRole('button', { name: 'Save' }).click()
  await expect(box.getByRole('alert')).toContainText('Write a size such as')
  await size.fill('0.5')
  await expect(box.getByLabel('Only tell the team')).toBeChecked()
  await box.getByLabel('Tell the team and stop the app').check()
  await box.getByRole('button', { name: 'Save' }).click()
  // It takes the app offline, so it asks first.
  const question = page.getByRole('dialog', { name: 'Let Podnest stop this app?' })
  await expect(question).toContainText('can write more than this before it is stopped')
  expect(await saved()).toEqual({ alert_mb: null, stop_app: false })
  await question.getByRole('button', { name: 'Save' }).click()
  await expect(question).toBeHidden()
  await expect.poll(saved).toEqual({ alert_mb: 512, stop_app: true })

  // Counting is the work of `engine`, which does not run here.
  const MB = 1024 ** 2
  await page.route(`**/services/${app.id}/disk`, (route) =>
    route.request().method() === 'GET'
      ? route.fulfill({
          json: {
            watched: { alert_mb: 512, stop_app: true },
            measured: {
              at: Date.now() - 3 * 60_000,
              total_bytes: 600 * MB,
              container_bytes: 40 * MB,
              volumes: [{ id: 'vol_1', name: 'Uploads', bytes: 560 * MB }],
            },
            problem: null,
            stopped: true,
            runs_until: null,
          },
        })
      : route.continue(),
  )
  await page.reload()
  await expect(box).toContainText('600 MB of 512 MB')
  await expect(box).toContainText('Uploads560 MB')
  await expect(box).toContainText('Podnest stopped this app because of its disk space')

  await page.unroute(`**/services/${app.id}/disk`)
  await box.getByRole('button', { name: 'Stop measuring' }).click()
  await expect.poll(saved).toBeNull()
  await expect(box.getByRole('button', { name: 'Measure disk space' })).toBeVisible()
})
