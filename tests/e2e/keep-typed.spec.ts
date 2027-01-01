import type { Page } from '@playwright/test'
import { expect, setUp, test, type Podnest } from './podnest.ts'

const question = (page: Page) => page.getByRole('dialog', { name: 'Close without saving?' })
const escape = (page: Page) => page.keyboard.press('Escape')

const openForm = async (page: Page, podnest: Podnest) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/connections`)
  const form = page.getByRole('dialog', { name: 'New connection' })
  const open = async () => {
    await page.getByRole('button', { name: 'New connection' }).click()
    await page.getByLabel('Provider').selectOption('Gitea')
    return form.getByLabel('Name', { exact: true })
  }
  return { form, open }
}

test('a window asks before typed text is lost', async ({ page, podnest }) => {
  const { form, open } = await openForm(page, podnest)
  // Nothing typed, so nothing to ask. What Podnest wrote itself does not count.
  let name = await open()
  await name.focus()
  await escape(page)
  await expect(form).toBeHidden()

  // Typed and taken back is the same.
  name = await open()
  const before = await name.inputValue()
  await name.fill('Ours')
  await name.fill(before)
  await escape(page)
  await expect(form).toBeHidden()

  name = await open()
  await name.fill('Ours')
  await escape(page)
  await expect(question(page)).toBeVisible()
  await expect(question(page).getByRole('button', { name: 'Keep writing' })).toBeFocused()
  // More of them close only the question and open it again, however fast.
  for (let i = 0; i < 6; i++) await escape(page)
  await expect(question(page)).toBeVisible()
  await escape(page)
  await expect(question(page)).toBeHidden()
  await expect(name).toHaveValue('Ours')
  await expect(name).toBeFocused()

  await escape(page)
  await question(page).getByRole('button', { name: 'Keep writing' }).click()
  await expect(name).toHaveValue('Ours')
  // Also when the keyboard is on no field.
  await form.getByRole('heading', { name: 'New connection' }).click()
  await escape(page)
  await question(page).getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  // The button says what it does, so it does not ask.
  name = await open()
  await name.fill('Ours')
  await form.getByRole('button', { name: 'Cancel' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('a saved window does not ask', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).first().click()
  await page.getByRole('dialog').getByLabel('Name').fill('Shop')
  await page.getByRole('dialog').getByRole('button', { name: 'Create' }).click()
  await expect(page.getByRole('heading', { name: 'Shop', level: 1 })).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

const unsaved = (page: Page) => page.getByRole('dialog', { name: 'Leave without saving?' })
const tab = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name, exact: true })

const FILE = 'services:\n  web:\n    image: nginx:1.29\n'

/** Calls the API as the person who is signed in on the page. */
async function call(page: Page, method: string, path: string, body?: object) {
  const answer = await page.evaluate(
    async ([method, path, body]) => {
      const headers = { 'content-type': 'application/json' }
      const answer = await fetch(`/api/v1${path}`, { method, headers, body })
      return { ok: answer.ok, text: await answer.text() }
    },
    [method, path, body && JSON.stringify(body)] as const,
  )
  expect(answer.ok, answer.text).toBe(true)
  return JSON.parse(answer.text)
}

/** An app and a pasted Compose project in a new project. */
async function make(page: Page) {
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const { items } = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const environment_id = items[0].id as string
  const app = await call(page, 'POST', '/services', {
    environment_id,
    kind: 'app',
    name: 'Web',
    source: { kind: 'git', repo: 'https://git.example.com/web.git' },
  })
  const stack = await call(page, 'POST', '/compose', {
    environment_id,
    name: 'Stack',
    compose: FILE,
  })
  return {
    app: `/projects/${project.id}/apps/${app.id}`,
    appId: app.id as string,
    stack: `/compose/${stack.id}`,
    stackId: stack.id as string,
  }
}

test('a tab and a page ask before unsaved changes are lost', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { app, stack } = await make(page)
  await page.goto(`${podnest.url}${stack}/env-vars`)
  await tab(page, 'Settings').click()
  await page.getByRole('button', { name: 'Open the Compose file' }).click()
  const file = page.getByLabel('Compose file', { exact: true })
  const text = `${FILE}# mine\n`
  await file.fill(text)
  await tab(page, 'Logs').click()
  await unsaved(page).getByRole('button', { name: 'Keep writing' }).click()
  await expect(file).toHaveValue(text)
  await page.goBack()
  await expect(unsaved(page)).toBeVisible()
  await escape(page)
  await expect(file).toHaveValue(text)
  await tab(page, 'Logs').click()
  await unsaved(page).getByRole('button', { name: 'Leave' }).click()
  await expect(page).toHaveURL(/\/logs$/)

  // A choice counts too, and saving it is enough.
  await page.goto(`${podnest.url}${app}/settings`)
  await page.getByLabel('How to build').selectOption('Dockerfile')
  await tab(page, 'Deploys').click()
  await escape(page)
  await page.getByRole('button', { name: 'Save settings' }).click()
  await tab(page, 'Deploys').click()
  await expect(page).toHaveURL(/\/deploys$/)

  // So does a rule, and a deleted app does not ask.
  await tab(page, 'Site rules').click()
  await page.getByLabel('Keep out').fill('203.0.113.7')
  await tab(page, 'Settings').click()
  await unsaved(page).getByRole('button', { name: 'Leave' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Other')
  await page.getByRole('button', { name: 'Delete app' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete app' }).click()
  await expect(page.getByRole('heading', { name: 'Shop', level: 1 })).toBeVisible()
})

test('a form with unsaved changes stays when somebody else saves', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { app, appId, stack, stackId } = await make(page)
  const note = page.getByText('These settings were changed somewhere else.')
  const name = page.getByLabel('Name', { exact: true })

  await page.goto(`${podnest.url}${stack}/settings`)
  await page.getByRole('button', { name: 'Open the Compose file' }).click()
  const file = page.getByLabel('Compose file', { exact: true })
  const text = `${FILE}# mine\n`
  await file.fill(text)
  await call(page, 'PATCH', `/compose/${stackId}`, { name: 'Renamed' })
  await expect(note).toBeVisible({ timeout: 15_000 })
  await expect(file).toHaveValue(text)
  await expect(name).toHaveValue('Stack')
  // Saving sends the file only, so the new name stays.
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await expect(note).toBeHidden()
  await expect(name).toHaveValue('Renamed')

  await page.goto(`${podnest.url}${app}/settings`)
  await page.getByLabel('Branch').fill('mine')
  await call(page, 'PATCH', `/services/${appId}`, { name: 'Renamed app' })
  await expect(note).toBeVisible({ timeout: 15_000 })
  await expect(page.getByLabel('Branch')).toHaveValue('mine')
  await page.getByRole('button', { name: 'Load the new ones' }).click()
  await expect(note).toBeHidden()
  await expect(name).toHaveValue('Renamed app')
  await expect(page.getByLabel('Branch')).toHaveValue('')
})
