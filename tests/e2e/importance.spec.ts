import { expect, setUp, test } from './podnest.ts'

test('a person chooses that an app sleeps first when memory is low, and takes it back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { Origin: podnest.url }
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) =>
    (await page.request.post(api + path, { data, headers })).json()
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const app = await post('/services', { environment_id, kind: 'app', name: 'demo' })
  // Here is no engine that lets it sleep and no address, so the test says how it is.
  let asleep = false
  let cannot: string | null = null
  await page.route(`**/api/v1/services/${app.id}/sleep`, async (route) => {
    const answer = await route.fetch()
    return route.fulfill({ response: answer, json: { ...(await answer.json()), asleep, cannot } })
  })
  const saved = async () => (await get(`/services/${app.id}/importance`)).place as string | null

  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}`)
  await page.getByRole('link', { name: 'Low memory' }).click()
  const first = page.getByRole('radio', { name: 'Sleeps first' })
  const stays = page.getByRole('radio', { name: 'Stays on' })
  const save = page.getByRole('button', { name: 'Save' })
  await expect(stays).toBeChecked()
  await expect(save).toBeDisabled()
  await first.check()
  await save.click()
  const question = page.getByRole('dialog', { name: 'Let demo sleep when memory is low?' })
  await expect(question).toContainText('no work in the background')
  expect(await saved()).toBeNull()
  await question.getByRole('button', { name: 'Let it sleep' }).click()
  await expect(page.getByText('demo may sleep when memory is low.')).toBeVisible()
  expect(await saved()).toBe('first')
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(stays).toBeChecked()
  expect(await saved()).toBeNull()

  await page.request.put(`${api}/services/${app.id}/importance`, {
    data: { place: 'last' },
    headers,
  })
  asleep = true
  await page.reload()
  await expect(page.getByRole('radio', { name: 'Sleeps if that is not enough' })).toBeChecked()
  await expect(page.getByText('Asleep', { exact: true })).toBeVisible()
  // Nothing to ask about when it stays on.
  await stays.check()
  await save.click()
  await expect(page.getByText('demo stays on when memory is low.')).toBeVisible()
  expect(await saved()).toBeNull()

  cannot = 'It has scheduled jobs.'
  await page.reload()
  await expect(page.getByText('This app cannot sleep. It has scheduled jobs.')).toBeVisible()
  await expect(stays).toHaveCount(0)
})
