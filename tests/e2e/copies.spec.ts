import { readFile } from 'node:fs/promises'
import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const title = (page: Page, name: string) => page.getByRole('heading', { name, level: 1 })

const tab = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name })

async function newProject(page: Page, name: string) {
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(title(page, name)).toBeVisible()
}

async function newApp(page: Page, name: string) {
  await page.getByRole('link', { name: 'New app' }).first().click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(title(page, name)).toBeVisible()
}

/** Ends on the settings of the app `Web`, in the project `Shop`. */
async function shopWithApp(page: Page) {
  await newProject(page, 'Shop')
  await newApp(page, 'Web')
  await tab(page, 'Settings').click()
}

test('a project is copied with its apps, and the copy can be taken back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await shopWithApp(page)
  await page.getByRole('link', { name: 'Shop' }).click()
  await tab(page, 'Settings').click()

  await page.getByRole('button', { name: 'Copy project' }).click()
  const form = page.getByRole('dialog', { name: 'Copy Shop', exact: true })
  await expect(form.getByLabel('Name of the copy')).toHaveValue('Shop copy')
  await expect(form.getByLabel('Name of the copy')).toBeFocused()
  await form.getByLabel('Name of the copy').fill('Shop 2')
  await form.getByRole('button', { name: 'Copy project' }).click()

  const question = page.getByRole('dialog', { name: 'Copy Shop to Shop 2?' })
  await expect(question).toContainText('The copied apps start with their first deploy.')
  await page.keyboard.press('Escape')
  await expect(question).toBeHidden()
  await form.getByRole('button', { name: 'Copy project' }).click()
  await question.getByRole('button', { name: 'Create the copy' }).click()

  await expect(title(page, 'Shop 2')).toBeVisible()
  await expect(page.getByRole('row').getByRole('link', { name: 'Web', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('button', { name: 'Undo' })).toBeHidden()
  await page.goto(podnest.url)
  await expect(page.getByRole('link', { name: 'Shop', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Shop 2' })).toBeHidden()
})

test('an environment is copied inside its project', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page, 'Shop')
  await tab(page, 'Settings').click()
  const environments = page.getByRole('region', { name: 'Environments' })
  await environments.getByRole('button', { name: 'Copy production' }).click()
  const form = page.getByRole('dialog', { name: 'Copy production', exact: true })
  await form.getByLabel('Name of the copy').fill('staging')
  await form.getByRole('button', { name: 'Copy environment' }).click()
  await page.getByRole('button', { name: 'Create the copy' }).click()
  await expect(environments.getByRole('button', { name: 'Rename staging' })).toBeVisible()
  await expect(form).toBeHidden()

  // The server says why not, and the form stays.
  await environments.getByRole('button', { name: 'Copy production' }).click()
  await form.getByLabel('Name of the copy').fill('staging')
  await form.getByRole('button', { name: 'Copy environment' }).click()
  await expect(form.getByRole('alert')).toContainText('staging')
  await expect(form.getByLabel('Name of the copy')).toHaveValue('staging')
  await page.keyboard.press('Escape')
  const question = page.getByRole('dialog', { name: 'Close without saving?' })
  await question.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(form).toBeHidden()
})

test('an app is copied to another project, and moved', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page, 'Blog')
  await page.getByRole('link', { name: 'Projects' }).first().click()
  await shopWithApp(page)

  await page.getByRole('button', { name: 'Copy app' }).click()
  const copy = page.getByRole('dialog', { name: 'Copy Web', exact: true })
  await expect(copy.getByLabel('Environment')).toHaveValue(/^env_/)
  await copy.getByLabel('Name of the copy').fill('Site')
  await copy.getByLabel('Environment').selectOption('Blog / production')
  await copy.getByRole('button', { name: 'Copy app' }).click()
  await page.getByRole('button', { name: 'Create the copy' }).click()
  await expect(title(page, 'Site')).toBeVisible()
  await expect(
    page.getByRole('navigation', { name: 'Breadcrumb' }).getByRole('link', { name: 'Blog' }),
  ).toBeVisible()

  await tab(page, 'Settings').click()
  await page.getByRole('button', { name: 'Move app' }).click()
  const move = page.getByRole('dialog', { name: 'Move Site', exact: true })
  await expect(move.getByRole('option')).toHaveText(['Shop / production'])
  await move.getByRole('button', { name: 'Move app' }).click()
  const question = page.getByRole('dialog', {
    name: 'Move Site to Shop / production?',
  })
  await expect(question).toContainText('It can no longer reach the databases')
  await question.getByRole('button', { name: 'Move it' }).click()
  const trail = page.getByRole('navigation', { name: 'Breadcrumb' })
  await expect(trail.getByRole('link', { name: 'Shop' })).toBeVisible()
  await expect(title(page, 'Site')).toBeVisible()
})

test('tags are made, given to an app, changed and deleted', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await shopWithApp(page)
  await page.getByRole('region', { name: 'Tags' }).getByRole('link', { name: 'Tags' }).click()

  await page.getByRole('button', { name: 'New tag' }).click()
  await page.getByLabel('Name', { exact: true }).fill('customer')
  await page.getByLabel('Color').fill('#1f6feb')
  await page.getByRole('button', { name: 'Create tag' }).click()
  await page.getByRole('button', { name: 'Change customer' }).click()
  await expect(page.getByLabel('Color')).toHaveValue('#1f6feb')
  await page.getByLabel('Name', { exact: true }).fill('client')
  await page.getByRole('button', { name: 'Save tag' }).click()
  await expect(page.getByRole('button', { name: 'Change client' })).toBeVisible()

  await page.goBack()
  const tags = page.getByRole('region', { name: 'Tags' })
  await tags.getByLabel('client').check()
  await tags.getByRole('button', { name: 'Save tags' }).click()
  await expect(page.getByText('The tags of Web were saved.')).toBeVisible()
  await page.reload()
  await expect(tags.getByLabel('client')).toBeChecked()

  await page.goto(`${podnest.url}/tags`)
  await page.getByRole('button', { name: 'Delete client' }).click()
  const question = page.getByRole('dialog', { name: 'Delete the tag client?' })
  await question.getByRole('button', { name: 'Delete tag' }).click()
  await expect(page.getByText('There are no tags yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('button', { name: 'Change client' })).toBeVisible()
})

test('a project is exported and imported', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await shopWithApp(page)
  await page.getByRole('link', { name: 'Shop' }).click()
  await tab(page, 'Settings').click()
  const started = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Export project' }).click()
  const form = page.getByRole('dialog', { name: 'Export Shop' })
  await form.getByRole('button', { name: 'Download' }).click()
  const download = await started
  expect(download.suggestedFilename()).toBe('shop.podnest.json')
  const path = await download.path()
  const text = JSON.parse(await readFile(path, 'utf8'))
  expect(text.name).toBe('Shop')
  text.environments[0].services[0].cron_jobs = [
    {
      name: 'Bills',
      schedule: '0 3 1 * *',
      time_zone: 'UTC',
      command: 'node bills.js',
    },
  ]
  const buffer = Buffer.from(JSON.stringify(text))
  const file = {
    name: 'shop.podnest.json',
    mimeType: 'application/json',
    buffer,
  }

  await page.getByRole('link', { name: 'Projects' }).first().click()
  await page.getByRole('link', { name: 'Import' }).click()
  const from = page.getByRole('navigation', { name: 'Where from' })
  await from.getByRole('link', { name: 'Podnest' }).click()
  await expect(page.getByRole('form', { name: 'Import from Podnest' })).toBeVisible()
  const look = page.getByRole('button', { name: 'Show what comes over' })
  const wrong = {
    name: 'a.json',
    mimeType: 'application/json',
    buffer: Buffer.from('{}'),
  }
  await page.getByLabel('File').setInputFiles(wrong)
  await look.click()
  await expect(page.getByRole('alert')).toHaveText('This is not a project that Podnest exported.')

  await page.getByLabel('File').setInputFiles(file)
  await page.getByLabel('Name', { exact: true }).fill('Second')
  await look.click()
  await expect(page.getByText(/^This creates 1 project, 1 environment and 1 app/)).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Comes over: Second, production' })).toBeVisible()
  await expect(page.getByText('node bills.js')).toBeVisible()
  await expect(page.getByLabel('File')).toBeHidden()
  await page.getByRole('button', { name: 'Back' }).click()
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Second')
  await look.click()
  await page.getByRole('button', { name: 'Import project' }).last().click()
  await expect(title(page, 'Second')).toBeVisible()
  await expect(page.getByRole('row').getByRole('link', { name: 'Web', exact: true })).toBeVisible()
})

test('a project is exported as Docker Compose files, with its secrets only after a yes', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await newProject(page, 'Shop')
  const api = `${podnest.url}/api/v1`
  const places = await (await page.request.get(`${api}/environments`)).json()
  const made = await page.request.post(`${api}/services`, {
    data: {
      environment_id: places.items[0].id,
      kind: 'database',
      name: 'Shop DB',
      database: { engine: 'postgres', password: 'correct-horse-battery' },
    },
  })
  expect(made.ok(), await made.text()).toBe(true)
  await tab(page, 'Settings').click()

  const form = page.getByRole('dialog', { name: 'Export Shop', exact: true })
  const secrets = form.getByLabel('Include passwords and other secret values')
  const exported = async (withSecrets: boolean) => {
    await page.getByRole('button', { name: 'Export project' }).click()
    await expect(secrets).toBeHidden()
    await form.getByLabel('Without Podnest, with Docker Compose').check()
    await expect(secrets).not.toBeChecked()
    await secrets.setChecked(withSecrets)
    if (withSecrets) await expect(form).toContainText('Everyone who has the file can read them.')
    await form.getByRole('button', { name: 'Download' }).click()
    const name = withSecrets ? 'Export Shop with its secret values?' : 'Export Shop?'
    const question = page.getByRole('dialog', { name, exact: true })
    await expect(question).toContainText(withSecrets ? 'Keep them private.' : 'Compose projects')
    const started = page.waitForEvent('download')
    await question.getByRole('button', { name: 'Download files' }).click()
    const download = await started
    expect(download.suggestedFilename()).toBe('shop.zip')
    await expect(form).toBeHidden()
    // The texts are not compressed, so they can be read as they are.
    return readFile(await download.path(), 'utf8')
  }

  const files = await exported(false)
  expect(files).toContain('shop/production/compose.yaml')
  expect(files).toContain('shop/README.md')
  expect(files).toContain('SHOP_DB_PASSWORD')
  expect(files).not.toContain('correct-horse-battery')
  expect(await exported(true)).toContain('correct-horse-battery')
})
