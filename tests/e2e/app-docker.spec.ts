import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** Makes an app with the real API and opens a tab of it. */
async function openApp(page: Page, url: string, tab: string) {
  const path = await page.evaluate(async () => {
    const call = async (method: string, path: string, body?: object) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        ...(body && { body: JSON.stringify(body) }),
      })
      if (!answer.ok) throw new Error(`${method} ${path}: ${await answer.text()}`)
      return answer.json()
    }
    const team_id = (await call('GET', '/me')).teams[0].id
    const project = await call('POST', '/projects', { team_id, name: 'Shop' })
    const environments = await call('GET', `/environments?project_id=${project.id}`)
    const app = await call('POST', '/services', {
      environment_id: environments.items[0].id,
      kind: 'app',
      name: 'Web',
      source: { kind: 'image', repo: 'nginx' },
    })
    return `/projects/${project.id}/apps/${app.id}`
  })
  await page.goto(`${url}${path}/${tab}`)
}

test('an app gets ports of the server, after a warning', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openApp(page, podnest.url, 'settings')
  const part = page.getByRole('region', { name: 'Ports' })
  await expect(part.getByText('This app has no ports.')).toBeVisible()

  await part.getByRole('button', { name: 'Add port' }).click()
  const first = part.getByRole('group', { name: 'Port 1' })
  await first.getByLabel('In the app').fill('25565')
  await first.getByLabel('On the server').fill('80')
  await part.getByRole('button', { name: 'Save ports' }).click()
  await expect(part.getByRole('alert')).toContainText('needs its port 80 itself')

  await first.getByLabel('On the server').fill('')
  await first.getByLabel('Kind').selectOption('udp')
  await part.getByRole('button', { name: 'Save ports' }).click()
  const question = page.getByRole('dialog', { name: 'Open these ports?' })
  await expect(question).toContainText('Everyone on the internet can reach port 20000')
  await question.getByRole('button', { name: 'Save ports' }).click()
  await expect(question).toBeHidden()
  await expect(first.getByLabel('On the server')).toHaveValue('20000')
  await expect(first.getByLabel('Kind')).toHaveValue('udp')
  await expect(first.getByLabel('Open to')).toHaveValue('everyone')

  await first.getByLabel('Open to').selectOption('server')
  await part.getByRole('button', { name: 'Save ports' }).click()
  await expect(question).toContainText('Only the server itself can reach port 20000')
  await expect(question).not.toContainText('Everyone')
  await question.getByRole('button', { name: 'Save ports' }).click()
  await expect(question).toBeHidden()
  await expect(part.getByText('SSH tunnel')).toBeVisible()
  await page.reload()
  await expect(first.getByLabel('Open to')).toHaveValue('server')

  await first.getByLabel('Open to').selectOption('address')
  const address = first.getByLabel('Address')
  await address.fill('127.0.0.1')
  await part.getByRole('button', { name: 'Save ports' }).click()
  await expect(part.getByRole('alert')).toContainText('Only this server')
  await address.fill('100.101.102.103')
  await part.getByRole('button', { name: 'Save ports' }).click()
  await expect(question).toContainText('port 20000 (at 100.101.102.103)')
  await expect(question).not.toContainText('Everyone on the internet')
  await question.getByRole('button', { name: 'Save ports' }).click()
  await expect(question).toBeHidden()
  await page.reload()
  await expect(first.getByLabel('Open to')).toHaveValue('address')
  await expect(address).toHaveValue('100.101.102.103')

  await first.getByRole('button', { name: 'Remove port 1' }).click()
  await part.getByRole('button', { name: 'Save ports' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Save ports' }).click()
  // The line is gone before it is saved, and a reload would stop the saving.
  await expect(page.getByRole('dialog')).toBeHidden()
  await expect(part.getByText('This app has no ports.')).toBeVisible()
  await page.reload()
  await expect(part.getByText('This app has no ports.')).toBeVisible()
})

test('Docker options are saved, and a wrong one is shown at its field', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await openApp(page, podnest.url, 'settings')
  const part = page.getByRole('region', { name: 'Docker options' })
  await part.getByRole('button', { name: 'Show options' }).click()
  await part.getByLabel('User').fill('1000:1000')
  await part.getByLabel('Folders in memory').fill('/tmp')
  await part.getByRole('button', { name: 'Save Docker options' }).click()
  await expect(part.getByText('“/tmp” does not look like: /tmp 64')).toBeVisible()
  await part.getByLabel('Folders in memory').fill('/tmp 64')
  await part.getByLabel('Stop signal').fill('9')
  await part.getByRole('button', { name: 'Save Docker options' }).click()
  await expect(part.getByLabel('Stop signal')).toHaveAttribute('aria-invalid', 'true')
  await part.getByLabel('Stop signal').fill('SIGINT')
  await part.getByLabel('Take all special rights of Linux away').check()
  await part.getByLabel('Rights to keep').fill('CHOWN')
  await part.getByRole('button', { name: 'Save Docker options' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()

  // The other settings are saved without touching these.
  await page.getByLabel('Memory in MB').first().fill('256')
  const saved = page.waitForResponse((answer) => answer.request().method() === 'PATCH')
  await page.getByRole('button', { name: 'Save settings' }).click()
  expect((await saved).ok()).toBe(true)
  await page.reload()
  await expect(page.getByLabel('Memory in MB').first()).toHaveValue('256')
  await expect(part.getByLabel('User')).toHaveValue('1000:1000')
  await expect(part.getByLabel('Folders in memory')).toHaveValue('/tmp 64')
  await expect(part.getByLabel('Rights to keep')).toHaveValue('CHOWN')
})

test('an app gets a config file, whose text can be changed', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openApp(page, podnest.url, 'volumes')
  await page.getByRole('button', { name: 'More' }).click()
  await page.getByRole('button', { name: 'Add config file' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Nginx')
  await page.getByLabel('File in the app').fill('/etc/nginx/nginx.conf')
  await page.getByLabel('Text', { exact: true }).fill('worker_processes 1;')
  await page.getByRole('button', { name: 'Add config file' }).last().click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('The app can read this file, not change it.')
  await question.getByRole('button', { name: 'Add file' }).click()
  await expect(page.getByText('Config file, the app only reads it')).toBeVisible()

  await page.getByRole('button', { name: 'Edit the text of Nginx' }).click()
  const text = page.getByRole('textbox', { name: 'Text of Nginx' })
  await expect(text).toHaveValue('worker_processes 1;')
  await text.fill('worker_processes 2;\nuser nginx;')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await question.getByRole('button', { name: 'Save text' }).click()
  await expect(text).toBeHidden()
  await page.getByRole('button', { name: 'Edit the text of Nginx' }).click()
  await expect(text).toHaveValue('worker_processes 2;\nuser nginx;')
})

test('the Owner of the first team gives an app a folder of the server', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await openApp(page, podnest.url, 'volumes')
  await page.getByRole('button', { name: 'More' }).click()
  await page.getByRole('button', { name: 'Add folder of the server' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Films')
  await page.getByLabel('Folder on the server').fill('/mnt/films')
  await page.getByLabel('Folder in the app').fill('/films')
  await page.getByRole('button', { name: 'Add folder', exact: true }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('cannot move to another server')
  await question.getByRole('button', { name: 'Add folder' }).click()
  await expect(
    page.getByText('Folder /mnt/films of the server, the app only reads it'),
  ).toBeVisible()
})

test('others are not offered a folder of the server', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.route(/\/api\/v1\/settings$/, (route) =>
    route.fulfill({ status: 403, json: { error: { code: 'forbidden', message: 'No.' } } }),
  )
  await openApp(page, podnest.url, 'volumes')
  await page.getByRole('button', { name: 'More' }).click()
  await expect(page.getByRole('button', { name: 'Add config file' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Add folder of the server' })).toBeHidden()
})
