import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

async function newProject(page: Page, name = 'My Shop') {
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible()
}

async function newApp(page: Page, name = 'Web') {
  await page.getByRole('link', { name: 'New app' }).first().click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible()
}

const tab = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name })

test('a project is renamed, deleted and brought back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)

  await tab(page, 'Settings').click()
  await page.getByLabel('Name', { exact: true }).fill('Our Shop')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('heading', { name: 'Our Shop', level: 1 })).toBeVisible()

  await page.getByRole('button', { name: 'Delete project' }).click()
  const question = page.getByRole('dialog', {
    name: 'Delete the project Our Shop?',
  })
  await page.keyboard.press('Escape')
  await expect(question).toBeHidden()
  await page.getByRole('button', { name: 'Delete project' }).click()
  await question.getByRole('button', { name: 'Delete project' }).click()

  await expect(page.getByText('You have no projects yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('link', { name: 'Our Shop' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Undo' })).toBeHidden()
})

test('environments are added, renamed and deleted, but production stays', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await newProject(page)
  await tab(page, 'Settings').click()

  const environments = page.getByRole('region', { name: 'Environments' })
  await environments.getByRole('button', { name: 'New environment' }).click()
  await environments.getByLabel('Name', { exact: true }).fill('staging')
  await environments.getByRole('button', { name: 'Create environment' }).click()
  await expect(environments.getByRole('row', { name: /staging/ })).toBeVisible()

  await environments.getByRole('button', { name: 'Rename staging' }).click()
  await environments.getByLabel('Name', { exact: true }).fill('testing')
  await environments.getByRole('button', { name: 'Save' }).click()
  await expect(environments.getByRole('row', { name: /testing/ })).toBeVisible()

  await expect(environments.getByRole('button', { name: 'Delete production' })).toHaveCount(0)
  await environments.getByRole('button', { name: 'Delete testing' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete environment' }).click()
  await expect(environments.getByRole('row', { name: /testing/ })).toBeHidden()

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(environments.getByRole('row', { name: /testing/ })).toBeVisible()
})

test('an app from Git is created with its env vars and deployed', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await page.getByRole('link', { name: 'New app' }).first().click()

  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('http://user:pass@example.com/web')
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  await expect(page.getByText(/Do not put a password or token in the address/)).toBeVisible()

  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/web.git')
  await page.getByLabel('Env vars').fill('API_URL=https://api.example.com\nTOKEN="abc def"')
  await page.getByRole('button', { name: 'Create and deploy' }).click()

  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
  await expect(page.getByText('acme/web').first()).toBeVisible()
  // Only `web` runs in this test, so nothing takes the deploy out of the queue.
  await expect(page.getByText('Waiting').first()).toBeVisible()
  await tab(page, 'Env vars').click()
  await expect(page.getByRole('row', { name: /API_URL/ })).toBeVisible()
  await expect(page.getByRole('row', { name: /TOKEN/ })).toBeVisible()
  await expect(page.getByText('abc def')).toHaveCount(0)
})

test('a wrong value under "More settings" is shown, not hidden', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await page.getByRole('link', { name: 'New app' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('acme/web')
  await page.getByText('More settings').click()
  await page.getByLabel('Folder of the app').fill('../other')
  await page.getByText('More settings').click()
  await expect(page.getByLabel('Folder of the app')).toBeHidden()
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  await expect(page.getByText(/must be inside the repo/)).toBeVisible()
})

test('a private repo is read with a connection', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  // Connections have no route yet.
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const connection = {
    id: 'con_1',
    team_id: me.teams[0].id,
    kind: 'git',
    provider: 'gitlab',
    name: 'Our GitLab',
    status: 'ok',
  }
  const repo = { name: 'acme/web', default_branch: 'main' }
  await page.route('**/api/v1/connections?*', (route) =>
    route.fulfill({ json: { items: [connection], next: null } }),
  )
  await page.route('**/api/v1/connections/con_1/repos*', (route) =>
    route.fulfill({ json: { items: [repo], next: null } }),
  )
  let sent: unknown
  await page.route('**/api/v1/services', (route) => {
    sent = route.request().postDataJSON().source
    return route.abort()
  })
  // The real answers were read a moment ago.
  await page.reload()
  await page.getByRole('link', { name: 'New app' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Read it with').selectOption('Our GitLab')
  await page
    .getByRole('list', { name: 'Repositories' })
    .getByRole('button', { name: 'acme/web' })
    .click()
  await expect(page.getByLabel('Repository', { exact: true })).toHaveValue('acme/web')
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  await expect(page.getByRole('alert')).toContainText('Podnest does not answer')
  expect(sent).toEqual({
    kind: 'git',
    repo: repo.name,
    connection_id: 'con_1',
    branch: null,
    root_dir: '',
  })
})

test('an app can come from a Docker image', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await page.getByRole('link', { name: 'New app' }).first().click()
  await page.getByLabel('Name', { exact: true }).fill('Proxy')
  await page.getByRole('radio', { name: 'Docker image' }).check()
  await page.getByLabel('Image', { exact: true }).fill('nginx:1.29')
  await page.getByText('More settings').click()
  await page.getByLabel('Port').fill('80')
  await page.getByRole('button', { name: 'Create without deploying' }).click()

  await expect(page.getByRole('heading', { name: 'Proxy', level: 1 })).toBeVisible()
  await expect(page.getByText('nginx:1.29').first()).toBeVisible()
  await expect(page.getByText('Not deployed', { exact: true })).toBeVisible()
  await tab(page, 'Settings').click()
  await expect(page.getByLabel('Port', { exact: true })).toHaveValue('80')
  await expect(page.getByText(/^Empty means the one of the image\./).first()).toBeVisible()
})

test('the settings of an app are checked, saved and put back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  await tab(page, 'Settings').click()

  await page.getByLabel('Health check path').fill('healthz')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText(/It must start with \//)).toBeVisible()

  await page.getByLabel('Health check path').fill('/healthz')
  await page.getByLabel('Branch').fill('release')
  await page.getByLabel('How to build').selectOption('Dockerfile')
  await page.getByLabel('Path of the Dockerfile').fill('docker/Dockerfile')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()

  await page.reload()
  await expect(page.getByLabel('Health check path')).toHaveValue('/healthz')
  await expect(page.getByLabel('Branch')).toHaveValue('release')
  await expect(page.getByLabel('Path of the Dockerfile')).toHaveValue('docker/Dockerfile')

  await page.getByLabel('Health check path').fill('/up')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByLabel('Health check path')).toHaveValue('/healthz')
})

test('chosen folders or tags deploy an app', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  await tab(page, 'Settings').click()
  await page.getByLabel('Only if one of these changed').fill('apps/web\n!apps/web/docs')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await page.reload()
  await expect(page.getByLabel('Only if one of these changed')).toHaveValue(
    'apps/web\n!apps/web/docs',
  )

  await page.getByLabel('Deploy when someone pushes').selectOption('A new tag')
  await page.getByLabel('Tags that deploy').fill('release-*')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await page.reload()
  await expect(page.getByLabel('Tags that deploy')).toHaveValue('release-*')

  const when = page.getByLabel('Deploy when someone pushes')
  await when.selectOption('Nothing, only when I press Deploy')
  await expect(page.getByLabel('Tags that deploy')).toBeHidden()
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Podnest does not look now', { exact: false })).toBeVisible()
  await page.reload()
  await expect(when).toHaveValue('hand')
  // The rule for tags is still there.
  await when.selectOption('A new tag')
  await expect(page.getByLabel('Tags that deploy')).toHaveValue('release-*')
})

test('an app is deleted and brought back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  await tab(page, 'Settings').click()
  await page.getByRole('button', { name: 'Delete app' }).click()
  const question = page.getByRole('dialog', { name: 'Delete the app Web?' })
  await question.getByRole('button', { name: 'Delete app' }).click()
  await expect(page.getByRole('heading', { name: 'My Shop', level: 1 })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Web' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('row').getByRole('link', { name: 'Web' })).toBeVisible()
})

test('env vars that the code names are added', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  // Nothing is deployed in this test, so this says what a deploy would have found.
  await page.route('**/api/v1/services/*/missing-env-vars', async (route) => {
    const url = route.request().url().replace('/missing-env-vars', '/env-vars')
    const { items } = (await (await page.request.get(url)).json()) as { items: { name: string }[] }
    const names = ['API_KEY', 'MAIL_FROM', 'LOG_LEVEL']
    const left = names.filter((name) => !items.some((item) => item.name === name))
    await route.fulfill({ json: { file: '.env.example', names: left } })
  })
  await tab(page, 'Env vars').click()
  await expect(page.getByText('3 names in .env.example are not set here')).toBeVisible()
  await page.getByRole('button', { name: 'Add them' }).click()
  const form = page.getByRole('dialog')
  await form.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(form.getByText('Fill in at least one value.')).toBeVisible()
  await form.getByLabel('API_KEY').fill('hunter2')
  await form.getByLabel('LOG_LEVEL').fill('debug')
  await form.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(form).toBeHidden()
  await expect(page.getByText('1 name in .env.example is not set here')).toBeVisible()
  const list = page.getByRole('table', { name: 'Env vars' })
  await expect(list.getByRole('row', { name: /API_KEY.*Saved, hidden/ })).toBeVisible()
  await expect(list.getByRole('row', { name: /LOG_LEVEL/ })).toBeVisible()
  await expect(list.getByRole('row', { name: /MAIL_FROM/ })).toHaveCount(0)

  await page.getByRole('button', { name: 'Add it' }).click()
  await form.getByLabel('MAIL_FROM').fill('shop@example.com')
  await form.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(page.getByText('not set here')).toHaveCount(0)
})

test('env vars are added, replaced and deleted, and secrets are never shown', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  await tab(page, 'Env vars').click()
  await expect(page.getByText('This app has no env vars yet.')).toBeVisible()

  await page.getByRole('button', { name: 'Add env vars' }).click()
  await page.getByRole('textbox', { name: 'Env vars' }).fill('PLAIN=hello')
  await page.getByLabel('Secret', { exact: true }).uncheck()
  await page.getByLabel('The build sees it too').uncheck()
  await page.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(page.getByRole('row', { name: /PLAIN.*hello.*Only the app/ })).toBeVisible()

  await page.getByRole('button', { name: 'Add env vars' }).click()
  await page.getByRole('textbox', { name: 'Env vars' }).fill('KEY=first')
  await page.getByRole('button', { name: 'Add', exact: true }).click()
  await expect(page.getByRole('row', { name: /KEY.*Saved, hidden.*Build and app/ })).toBeVisible()

  // An updated file: nothing changes before the choice, and one undo takes all back.
  const file = 'KEY=again\nPLAIN=hello\nHOST=db\nURL=http://${HOST}/${GONE}'
  for (const choice of ['Cancel', 'Add and replace']) {
    await page.getByRole('button', { name: 'Add env vars' }).click()
    await page.getByRole('textbox', { name: 'Env vars' }).fill(file)
    await expect(page.getByText('New: HOST, URL.')).toBeVisible()
    await expect(page.getByText('Already there, and get this value: KEY.')).toBeVisible()
    await expect(page.getByText('Already there with this value: PLAIN.')).toBeVisible()
    await expect(page.getByText('Filled in from the other lines: URL.')).toBeVisible()
    await expect(page.getByText('so it stays as written: ${GONE}.')).toBeVisible()
    await expect(page.getByRole('row', { name: /HOST/ })).toHaveCount(0)
    await page.getByRole('button', { name: choice }).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
  }
  await expect(page.getByRole('row', { name: /HOST/ })).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('row', { name: /HOST/ })).toHaveCount(0)
  await expect(page.getByRole('row', { name: /KEY/ })).toBeVisible()

  await page.getByRole('button', { name: 'Change PLAIN' }).click()
  await expect(page.getByLabel('The build sees it too')).not.toBeChecked()
  await page.getByLabel('The build sees it too').check()
  await page.getByLabel('New value').fill('bye')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('row', { name: /PLAIN.*bye.*Build and app/ })).toBeVisible()

  await page.getByRole('button', { name: 'Change KEY' }).click()
  await page.getByRole('button', { name: 'Share with the project' }).click()
  await expect(page.getByRole('row', { name: /KEY.*All apps in this project/ })).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('row', { name: /KEY.*Only this app/ })).toBeVisible()

  await page.getByRole('button', { name: 'Delete KEY' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete env var' }).click()
  await expect(page.getByRole('row', { name: /KEY/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('row', { name: /KEY/ })).toBeVisible()
})

test('someone who may only look sees no buttons that change something', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  // Inviting people has no route yet, so the answer of `/me` is changed instead.
  await page.route('**/api/v1/me', async (route) => {
    const answer = await route.fetch()
    const me = await answer.json()
    for (const team of me.teams) Object.assign(team, { role: 'Viewer', permissions: ['*.read'] })
    await route.fulfill({ response: answer, json: me })
  })
  await page.reload()
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Deploy' })).toHaveCount(0)
  await tab(page, 'Settings').click()
  await expect(page.getByLabel('Health check path')).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Save settings' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Delete app' })).toHaveCount(0)
  await page.getByRole('link', { name: 'My Shop' }).click()
  await expect(page.getByRole('row').getByRole('link', { name: 'Web' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'New app' })).toHaveCount(0)
})

test('the bin lists what was deleted and brings it back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await tab(page, 'Settings').click()
  await page.getByRole('button', { name: 'Delete project' }).click()
  const question = page.getByRole('dialog', {
    name: 'Delete the project My Shop?',
  })
  await question.getByRole('button', { name: 'Delete project' }).click()
  await expect(page.getByText('You have no projects yet.')).toBeVisible()

  await page.getByRole('link', { name: 'Bin' }).click()
  await expect(page.getByRole('row', { name: /My Shop/ })).toBeVisible()
  await page.getByRole('button', { name: 'Restore My Shop' }).click()
  await expect(page.getByText('The bin is empty.')).toBeVisible()
  await page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('link', { name: 'Projects' })
    .click()
  await expect(page.getByRole('link', { name: 'My Shop' })).toBeVisible()
})

test('the bin says what comes back first for an app deleted before its project', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await newProject(page)
  const first = { id: 'prj_1', kind: 'project', name: 'Old Shop' }
  const item = { deleted_at: Date.now(), purged_at: Date.now() + 1e8, kind: 'service' }
  const items = [
    { ...item, id: 'svc_1', name: 'orders', first },
    { ...item, id: 'svc_2', name: 'hidden', first: { ...first, name: null } },
  ]
  await page.route('**/bin?*', (route) => route.fulfill({ json: { items, next: null } }))
  await page.goto(`${podnest.url}/projects/bin`)
  const row = page.getByRole('row', { name: /orders/ })
  await expect(row).toContainText('after its project Old Shop, which is in the bin too')
  await expect(page.getByRole('row', { name: /hidden/ })).toContainText('after its project, which')
  await expect(page.getByRole('button', { name: /hidden/ })).toHaveCount(0)
  const asked = page.waitForRequest('**/bin/prj_1/restore')
  await row.getByRole('button', { name: 'Restore Old Shop first, for orders' }).click()
  await asked
})

test('the first steps lead to a first app, and stay away once closed', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const steps = page.getByRole('region', { name: 'First steps' })
  await expect(steps.getByText('0 of 5 done')).toBeVisible()
  await steps.getByRole('link', { name: 'Create an app' }).click()
  await page.getByLabel('Name', { exact: true }).fill('My Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name: 'My Shop', level: 1 })).toBeVisible()

  const main = page.getByRole('navigation', { name: 'Main' })
  await main.getByRole('link', { name: 'Projects' }).click()
  await steps.getByRole('link', { name: 'Create an app' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByLabel('Repository', { exact: true }).fill('acme/web')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()

  await main.getByRole('link', { name: 'Projects' }).click()
  await expect(steps.getByText('Create an app (done)')).toBeVisible()
  await steps.getByRole('button', { name: 'Close' }).click()
  await expect(steps).toBeHidden()
  await page.reload()
  await expect(page.getByRole('link', { name: 'My Shop' })).toBeVisible()
  await expect(steps).toBeHidden()
})

test('every tab of an app is within reach, also on a small screen', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  const next = page.getByRole('button', { name: 'Show the next tabs' })
  const back = page.getByRole('button', { name: 'Show the tabs before' })
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 800 })
    await expect(back).toBeHidden()
    // Each click moves on, until the last tab is there and the button is gone.
    await expect(async () => {
      if (await next.isVisible()) await next.click({ timeout: 1000 })
      await expect(next).toBeHidden({ timeout: 500 })
    }).toPass()
    await expect(tab(page, 'Settings')).toBeInViewport({ ratio: 1 })
    await tab(page, 'Settings').click()
    await expect(tab(page, 'Settings')).toHaveAttribute('aria-current', 'page')

    await expect(async () => {
      if (await back.isVisible()) await back.click({ timeout: 1000 })
      await expect(back).toBeHidden({ timeout: 500 })
    }).toPass()
    await tab(page, 'Overview').click()
    await expect(tab(page, 'Overview')).toHaveAttribute('aria-current', 'page')
  }
})

test('from an app in staging, the way back leads to staging', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await tab(page, 'New environment').click()
  await page.getByRole('dialog').getByLabel('Name').fill('Staging')
  await page.getByRole('dialog').getByRole('button', { name: 'Create environment' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await tab(page, 'Staging').click()
  const isOpen = () => expect(tab(page, 'Staging')).toHaveAttribute('aria-current', 'page')
  await isOpen()

  // A new app goes to where the person was, and so does the way back from its form.
  await page.getByRole('link', { name: 'New app' }).first().click()
  await expect(page.getByLabel('Environment')).toHaveValue(/^env_/)
  await expect(page.getByLabel('Environment').locator('option:checked')).toHaveText('Staging')
  const back = page.getByRole('navigation', { name: 'Breadcrumb' })
  await back.getByRole('link', { name: 'My Shop' }).click()
  await isOpen()

  await newApp(page)
  await back.getByRole('link', { name: 'My Shop' }).click()
  await isOpen()
  await page.getByRole('row').getByRole('link', { name: 'Web' }).click()
  await tab(page, 'Settings').click()
  await page.getByRole('button', { name: 'Delete app' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete app' }).click()
  await isOpen()
})

test('Visit leads to the own domain of an app once it works', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page)
  await newApp(page)
  let status = 'waiting_for_dns'
  await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
    const response = await route.fetch()
    const json = { ...(await response.json()), live_deploy_id: 'dep_1', url: 'https://web.a.test' }
    return route.fulfill({ response, json })
  })
  await page.route(/\/api\/v1\/services\/[^/]+\/domains\?/, (route) =>
    route.fulfill({
      json: {
        items: [
          { id: 'dom_1', host: 'shop.com', path: '/', headers: {}, access_rules: {}, status },
        ],
        next: null,
      },
    }),
  )
  const visit = page.getByRole('link', { name: 'Visit', exact: true })
  await page.reload()
  await expect(visit).toHaveAttribute('href', 'https://web.a.test')
  status = 'live'
  await page.reload()
  await expect(visit).toHaveAttribute('href', 'https://shop.com')
  await expect(page.getByRole('region', { name: 'Details' })).toContainText('shop.com')
})

test('the order of the projects and a pin stay after a reload', async ({ page, podnest }) => {
  await setUp(page, podnest)
  for (const name of ['Shop', 'Blog', 'Docs']) {
    await newProject(page, name)
    await page.goto(new URL('/projects', page.url()).href)
  }
  const list = page.getByRole('list', { name: 'Projects' })
  const names = () => list.getByRole('link').allTextContents()
  await expect.poll(names).toEqual(['Shop', 'Blog', 'Docs'])
  await page.getByLabel('Order').selectOption('By name')
  await expect.poll(names).toEqual(['Blog', 'Docs', 'Shop'])
  await list.getByRole('button', { name: 'Pin Shop' }).click()
  await expect.poll(names).toEqual(['Shop', 'Blog', 'Docs'])
  await page.reload()
  await expect.poll(names).toEqual(['Shop', 'Blog', 'Docs'])
  await expect(page.getByLabel('Order')).toHaveValue('name')
  await list.getByRole('button', { name: 'Pin Shop' }).click()
  await expect.poll(names).toEqual(['Blog', 'Docs', 'Shop'])
})
