import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const call = (page: Page, method: string, path: string, body?: object) =>
  page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        ...(body && { body: JSON.stringify(body) }),
      })
      if (!answer.ok) throw new Error(`${method} ${path}: ${await answer.text()}`)
      return answer.json()
    },
    [method, path, body] as const,
  )

test('an app looks for new commits without a webhook', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const make = (name: string, source: object) =>
    call(page, 'POST', '/services', {
      environment_id: environments.items[0].id,
      kind: 'app',
      name,
      source,
    })
  const repo = 'https://git.example/acme/shop.git'
  const app = await make('my-shop', { kind: 'git', repo, branch: 'main' })
  const image = await make('web', { kind: 'image', repo: 'nginx' })

  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}/settings`)
  const part = page.getByRole('region', { name: 'Without a webhook' })
  const choice = part.getByLabel('Look for new commits')
  await expect(choice).toHaveValue('')
  await expect(part.getByRole('button', { name: 'Save' })).toBeDisabled()
  await choice.selectOption('Every 5 minutes')
  await part.getByRole('button', { name: 'Save' }).click()
  await expect(part.getByText(/The first look comes|Last look/)).toBeVisible()
  const state = () => call(page, 'GET', `/services/${app.id}/git-poll`)
  expect((await state()).every_minutes).toBe(5)

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(choice).toHaveValue('')
  expect((await state()).every_minutes).toBeNull()

  // What a look that did not work shows.
  await page.route(/\/services\/[^/]+\/git-poll/, (route) =>
    route.fulfill({
      json: {
        cannot: null,
        every_minutes: 15,
        looked_at: Date.now() - 180_000,
        problem: 'The Git server did not answer within 20 seconds.',
      },
    }),
  )
  await page.reload()
  await expect(choice).toHaveValue('15')
  await expect(part.getByRole('status')).toContainText('did not answer within 20 seconds')
  if (process.env.PICTURES) {
    await part.scrollIntoViewIfNeeded()
    await page.screenshot({ path: `${process.env.PICTURES}/git-polls.png` })
    await page.setViewportSize({ width: 390, height: 844 })
    await part.scrollIntoViewIfNeeded()
    await page.screenshot({ path: `${process.env.PICTURES}/git-polls-phone.png` })
  }

  // An app from an image has no commits.
  await page.goto(`${podnest.url}/projects/${project.id}/apps/${image.id}/settings`)
  await expect(page.getByRole('button', { name: 'Save settings' })).toBeVisible()
  await expect(part).toHaveCount(0)
})
