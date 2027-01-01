import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** An app made through the real API. */
async function openDeploys(page: Page, url: string) {
  const post = async (path: string, data: unknown) => {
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
    source: { kind: 'git', repo: 'https://git.example/shop.git' },
  })
  await page.goto(`${url}/projects/${project.id}/apps/${app.id}/deploys`)
  return app.id
}

const pictures = async (page: Page, name: string) => {
  if (!process.env.PICTURES) return
  for (const [width, height] of [
    [1440, 900],
    [1280, 800],
    [390, 844],
  ] as const) {
    await page.setViewportSize({ width, height })
    await page.screenshot({ path: `${process.env.PICTURES}/${name}-${width}.png`, fullPage: true })
  }
  await page.setViewportSize({ width: 1280, height: 800 })
}

test('quiet times are chosen, a deploy waits, and it is started anyway', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await openDeploys(page, podnest.url)
  const box = page.getByRole('region', { name: 'Deploy times' })
  await expect(box.getByText('Deploys start at any time')).toBeVisible()

  await box.getByRole('button', { name: 'Choose quiet times' }).click()
  const form = page.getByRole('dialog')
  await form.getByRole('button', { name: 'Friday evening to Monday morning' }).click()
  await expect(form.getByRole('group')).toHaveCount(3)
  await expect(form.getByRole('button', { name: 'Remove Saturday and Sunday' })).toBeVisible()
  await pictures(page, 'quiet-form')
  await form.getByRole('button', { name: 'Remove Saturday and Sunday' }).click()
  await form.getByRole('button', { name: 'Remove Monday' }).click()
  // Every day, but for the hour that begins in two hours, so that it is a quiet time now.
  for (const day of ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Saturday', 'Sunday']) {
    await form.getByRole('button', { name: day, exact: true }).click()
  }
  const hour = (plus: number) =>
    `${String((new Date().getUTCHours() + plus) % 24).padStart(2, '0')}:00`
  await form.getByLabel('From').fill(hour(3))
  await form.getByLabel('Until').fill(hour(2))
  await form.getByLabel('Time zone').fill('Mars')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(form.getByText('This time zone is not known.')).toBeVisible()
  await form.getByLabel('Time zone').fill('UTC')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(form).toBeHidden()
  await expect(box.getByText('No deploys at these times')).toBeVisible()
  await expect(box.getByText('Every day, ')).toBeVisible()

  await page.getByRole('button', { name: 'Deploy', exact: true }).click()
  await page.waitForURL(/\/deploys\/dep_/)
  await expect(page.getByText('This app is not deployed at this time.')).toBeVisible()
  await pictures(page, 'waiting-deploy')
  await page.goBack()
  await expect(box.getByText('Deploy 1 waits until')).toBeVisible()

  await box.getByRole('button', { name: 'Plan a deploy' }).click()
  await form.getByRole('button', { name: /^Day: / }).click()
  const calendar = page.getByRole('dialog', { name: 'Day' })
  await calendar.locator('[data-day]:enabled').last().click()
  // The suggested time is outside the quiet times, on every day.
  await expect(form.getByLabel('Time', { exact: true })).toHaveValue(/:00$/)
  await pictures(page, 'plan-form')
  await form.getByRole('button', { name: 'Plan it' }).click()
  await expect(box.getByText('A deploy is planned for')).toBeVisible()
  await pictures(page, 'deploy-times')
  await box.getByRole('button', { name: 'Take away' }).click()
  await expect(box.getByText('A deploy is planned for')).toBeHidden()

  await box.getByRole('button', { name: 'Start it now' }).click()
  await form.getByRole('button', { name: 'Start it now' }).click()
  await expect(box.getByText('Deploy 1 waits until')).toBeHidden()

  await box.getByRole('button', { name: 'Change' }).click()
  await form.getByRole('button', { name: 'Remove Every day' }).click()
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(box.getByText('Deploys start at any time')).toBeVisible()
})
