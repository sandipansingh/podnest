import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const SHA = '95dcfa3633004da0049d3d0fa03f80589cbcaf31'

/** An app with one deploy of a commit, made through the real API. */
async function deployed(page: Page, url: string, repo: string) {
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
    source: { kind: 'git', repo },
  })
  const deploy = await post(`/services/${app.id}/deploys`, { commit_sha: SHA })
  // Nothing builds it here, so it becomes one of the older ones.
  await post(`/deploys/${deploy.id}/cancel`, {})
  return { app: `${url}/projects/${project.id}/apps/${app.id}`, deploy: deploy.id }
}

test('a deploy leads to its commit at the Git host', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const made = await deployed(page, podnest.url, 'https://github.com/acme/shop.git')
  const link = page.getByRole('link', { name: 'Commit 95dcfa3 at your Git host' })
  const address = `https://github.com/acme/shop/commit/${SHA}`
  await page.context().route('https://github.com/**', (route) => route.fulfill({ body: 'GitHub' }))
  for (const place of [`${podnest.url}/deploys`, made.app, `${podnest.url}/deploys/${made.deploy}`]) {
    await page.goto(place)
    await expect(link).toHaveAttribute('href', address)
  }

  // The row around it still opens the deploy.
  await page.goto(`${made.app}/deploys`)
  const opened = page.waitForEvent('popup')
  await link.click()
  expect((await opened).url()).toBe(address)
  await expect(page).toHaveURL(`${made.app}/deploys`)
  await page.getByRole('link', { name: 'Open deploy 1' }).click()
  await expect(page).toHaveURL(`${podnest.url}/deploys/${made.deploy}`)
})

test('a commit at an unknown host is no link', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const made = await deployed(page, podnest.url, 'git@github.com:acme/shop.git')
  await page.goto(`${podnest.url}/deploys/${made.deploy}`)
  await expect(page.getByText('95dcfa3')).toBeVisible()
  await expect(page.getByRole('link', { name: /^Commit/ })).toHaveCount(0)
})
