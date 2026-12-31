import { generateKeyPairSync } from 'node:crypto'
import type { Page } from '@playwright/test'
import { expect, openSettings, type Podnest, setUp, test } from './podnest.ts'

/** The address is made up, so nothing here asks the real GitHub. */
async function connectGitHub(page: Page, podnest: Podnest) {
  const { privateKey } = generateKeyPairSync('rsa', {
    modulusLength: 2048,
    publicKeyEncoding: { type: 'spki', format: 'pem' },
    privateKeyEncoding: { type: 'pkcs1', format: 'pem' },
  })
  const settings = {
    app_id: '1',
    private_key: privateKey,
    url: 'https://github.example.com',
  }
  const headers = { Origin: podnest.url }
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const answer = await page.request.post(`${podnest.url}/api/v1/connections`, {
    headers,
    data: { team_id: me.teams[0].id, kind: 'git', provider: 'github', name: 'GitHub', settings },
  })
  expect(answer.ok(), await answer.text()).toBe(true)
}

async function addRunner(page: Page, repo: string) {
  await page.getByRole('button', { name: 'Add runner' }).click()
  const form = page.getByRole('dialog', { name: 'Add a runner' })
  await form.getByLabel('Repository').fill(repo)
  await form.getByRole('button', { name: 'Add runner' }).click()
  await expect(form).toBeHidden()
}

test('a runner is added, changed, deleted and brought back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openSettings(page, 'GitHub runners')
  await expect(page.getByText('Experimental', { exact: true })).toBeVisible()
  await expect(page.getByText(/run code on your server/)).toBeVisible()
  await expect(page.getByRole('link', { name: 'Connect GitHub' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Add runner' })).toBeHidden()

  await connectGitHub(page, podnest)
  await page.reload()
  await addRunner(page, 'acme/shop')
  const row = page.getByRole('row', { name: /acme\/shop/ })
  await expect(row.getByText('Ready')).toBeVisible()
  await expect(row.getByText('2 GB, 2 CPUs')).toBeVisible()

  await page.getByRole('button', { name: 'Change acme/shop' }).click()
  const form = page.getByRole('dialog', { name: 'Change the runner for acme/shop' })
  await form.getByLabel('Label').fill('linux')
  await form.getByLabel('CPUs').fill('1.5')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(form.getByText(/Every runner has this label/)).toBeVisible()
  await form.getByLabel('Label').fill('big')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(row.getByText('2 GB, 1.5 CPUs')).toBeVisible()

  await page.getByRole('button', { name: 'Delete acme/shop' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete runner' }).click()
  await expect(page.getByText('There are no runners yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(row.getByText('2 GB, 1.5 CPUs')).toBeVisible()
})

test('a runner that cannot start jobs says why', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await connectGitHub(page, podnest)
  await page.route('**/api/v1/ci-runners', async (route) => {
    const runner = { id: 'cir_1', connection_id: 'con_1', repo: 'acme/shop', running: 0 }
    await route.fulfill({ json: [{ ...runner, problem: 'The app needs Actions: read.' }] })
  })
  await openSettings(page, 'GitHub runners')
  await expect(page.getByText('acme/shop: The app needs Actions: read.')).toBeVisible()
  await expect(page.getByText('Problem', { exact: true })).toBeVisible()
})
