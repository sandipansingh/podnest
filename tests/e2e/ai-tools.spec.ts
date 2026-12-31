import { expect, setUp, test } from './podnest.ts'

test('a person lets an AI delete projects without asking, and takes it back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const headers = { origin: podnest.url }
  const send = async (path: string, data: object) =>
    (await page.request.post(`${api}${path}`, { headers, data })).json()
  const me = await (await page.request.get(`${api}/me`)).json()
  const team_id = me.teams[0].id
  const key = { team_id, name: 'Helper', permissions: ['*'], for_ai: true }
  const { token } = await send('/api-keys', key)
  // An AI calls without the browser's cookie.
  const deleteOne = async (name: string) => {
    const { id } = await send('/projects', { team_id, name })
    const authorization = `Bearer ${token}`
    return (await fetch(`${api}/projects/${id}`, { method: 'DELETE', headers: { authorization } }))
      .status
  }
  expect(await deleteOne('One')).toBe(202)

  await page.getByRole('link', { name: 'AI tools' }).click()
  const box = page.getByLabel('Delete projects')
  await expect(box).not.toBeChecked()
  await expect(page.getByText(/7 days/)).toBeVisible()
  await box.check()
  await page.getByRole('button', { name: 'Save' }).click()
  // Opening the door asks first.
  const question = page.getByRole('dialog')
  await expect(question.getByText('Delete projects')).toBeVisible()
  await question.getByRole('button', { name: 'Allow' }).click()
  await expect(question).toHaveCount(0)
  expect(await deleteOne('Two')).toBe(200)

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(box).not.toBeChecked()
  expect(await deleteOne('Three')).toBe(202)
})

test('the server takes every action that the page offers', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/ai-tools`)
  const boxes = page.getByRole('group', { name: /without asking/ }).getByRole('checkbox')
  await expect(boxes.first()).toBeVisible()
  for (const box of await boxes.all()) await box.check()
  await page.getByRole('button', { name: 'Save' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Allow' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.reload()
  await expect(boxes.first()).toBeChecked()
  for (const box of await boxes.all()) await expect(box).toBeChecked()

  // Taking rights away needs no question.
  await boxes.first().uncheck()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('button', { name: 'Undo' })).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('the page shows how to connect an AI app', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/ai-tools`)
  await expect(page.getByLabel('Settings for the AI app')).toHaveValue(
    new RegExp(`"${podnest.url}"`),
  )
  await expect(page.getByText(/needs https/)).toHaveCount(0)
  await page.getByRole('link', { name: 'Make a key' }).click()
  await expect(page.getByRole('heading', { name: 'API keys', level: 1 })).toBeVisible()
})

test('people outside the first team can connect, but not decide', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.route('**/api/v1/settings', (route) =>
    route.fulfill({
      status: 403,
      json: { error: { code: 'forbidden', message: 'You may not do this.' } },
    }),
  )
  await page.goto(`${podnest.url}/ai-tools`)
  await expect(page.getByText(/Only people in the first team/)).toBeVisible()
  await expect(page.getByLabel('Settings for the AI app')).toBeVisible()
  await expect(page.getByRole('checkbox')).toHaveCount(0)
})
