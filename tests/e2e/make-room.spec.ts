import { expect, setUp, test } from './podnest.ts'

test('a person chooses how many versions stay and when to make room', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { Origin: podnest.url }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(api + path, { data, headers })
    expect(answer.ok(), await answer.text()).toBe(true)
    return answer.json()
  }
  const rules = async () => (await get('/make-room')).rules

  await page.goto(`${podnest.url}/settings`)
  await page.getByRole('link', { name: 'Disk', exact: true }).click()
  const number = page.getByLabel('Versions to keep')
  await expect(number).toHaveValue('10')
  await number.fill('0')
  await expect(page.getByRole('button', { name: 'Save the number' })).toBeDisabled()
  await number.fill('3')
  await page.getByRole('button', { name: 'Save the number' }).click()
  // It deletes versions, so it asks first.
  const question = page.getByRole('dialog', { name: 'Save this for all servers?' })
  await expect(question).toContainText('In 10 minutes, Podnest deletes the versions')
  expect((await rules()).kept).toBe(10)
  await question.getByRole('button', { name: 'Save' }).click()
  await expect(question).toBeHidden()
  await expect.poll(rules).toEqual({ kept: 3, automatic: true, percent: 85 })

  await page.getByLabel('Start when a disk is this full').fill('70')
  await page.getByRole('button', { name: 'Save the limit' }).click()
  await expect.poll(rules).toEqual({ kept: 3, automatic: true, percent: 70 })
  await page.getByRole('button', { name: 'Switch making room by itself off' }).click()
  await expect(question).toContainText('Nothing makes room by itself any more')
  await question.getByRole('button', { name: 'Save' }).click()
  await expect(question).toBeHidden()
  await expect.poll(rules).toEqual({ kept: 3, automatic: false, percent: 70 })
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect.poll(rules).toEqual({ kept: 3, automatic: true, percent: 70 })

  // `engine` does the work, and does not run here.
  await expect(page.getByText('Podnest did not have to make room yet')).toBeVisible()
  await page.getByRole('button', { name: /^Make room on .* now$/ }).click()
  const now = page.getByRole('dialog', { name: /^Make room on/ })
  await expect(now).toContainText('build cache')
  await now.getByRole('button', { name: 'Make room' }).click()
  await expect(page.getByText('Making room', { exact: true })).toBeVisible()

  // One app.
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const source = { kind: 'image', repo: 'nginx' }
  const app = await post('/services', { environment_id, kind: 'app', name: 'Web', source })
  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/usage`)
  const box = page.getByRole('region', { name: 'Earlier versions' })
  await expect(box).toContainText('Empty keeps 3, as for all apps')
  await box.getByLabel('Versions to keep').fill('5')
  await box.getByRole('button', { name: 'Save' }).click()
  const saved = async () => (await get(`/services/${app.id}/kept-versions`)).kept
  await expect.poll(saved).toBe(5)
})
