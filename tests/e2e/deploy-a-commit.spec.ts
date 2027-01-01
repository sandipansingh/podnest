import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const SHA = '95dcfa3633004da0049d3d0fa03f80589cbcaf31'

/** Opens the deploys of a new app, made through the real API. */
async function openDeploys(page: Page, url: string, source: object) {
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
  const environment_id = environments.items[0].id
  const app = await post('/services', { environment_id, kind: 'app', name: 'Web', source })
  await page.goto(`${url}/projects/${project.id}/apps/${app.id}/deploys`)
}

test('a person deploys a commit that they name', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const repo = 'https://git.example/shop.git'
  await openDeploys(page, podnest.url, { kind: 'git', repo, branch: 'main' })
  await page.getByRole('button', { name: 'Deploy a commit' }).click()
  const form = page.getByRole('dialog')
  await expect(form.getByText('It must be on the branch main.')).toBeVisible()
  const field = form.getByLabel('Commit')
  await expect(field).toBeFocused()

  // The short ID is not enough, so nothing starts.
  await field.fill(SHA.slice(0, 7))
  await form.getByRole('button', { name: 'Deploy', exact: true }).click()
  await expect(form).toBeVisible()
  expect(await field.evaluate((input: HTMLInputElement) => input.validity.patternMismatch)).toBe(true)

  await field.fill(` ${SHA} `)
  await form.getByRole('button', { name: 'Deploy', exact: true }).click()
  await page.waitForURL(/\/deploys\/dep_/)
  await expect(page.getByText('95dcfa3')).toBeVisible()
  const id = page.url().split('/').at(-1)
  const deploy = await page.request.get(`${podnest.url}/api/v1/deploys/${id}`)
  expect(((await deploy.json()) as { commit_sha: string }).commit_sha).toBe(SHA)
})

test('an app without commits has no such button', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openDeploys(page, podnest.url, { kind: 'image', repo: 'nginx' })
  await expect(page.getByText('There are no deploys yet.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Deploy a commit' })).toHaveCount(0)
})
