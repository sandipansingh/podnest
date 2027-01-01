import type { Page } from '@playwright/test'
import { expect, type Podnest, setUp, test } from './podnest.ts'

// Only `web` runs here. The state, the logs and the deploys are the part of `engine`, so the last
// test plays it. `crates/engine/tests/compose.rs` has the real one.

const FILE = `services:
  web:
    image: nginx:1.29
    ports: ["80"]
    volumes: ["./nginx.conf:/etc/nginx/nginx.conf:ro"]
  db:
    image: postgres:17
    environment:
      POSTGRES_PASSWORD: \${DB_PASSWORD}
`

async function newProject(page: Page, podnest: Podnest) {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill('My Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await page.getByRole('button', { name: 'More' }).click()
  await page.getByRole('link', { name: 'New Compose project' }).click()
  await expect(page.getByRole('heading', { name: 'New Compose project' })).toBeVisible()
}

async function paste(page: Page, name = 'Stack') {
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByLabel('Compose file', { exact: true }).fill(FILE)
  await page.getByRole('button', { name: 'Add file' }).click()
  const file = page.getByRole('group', { name: 'File 1' })
  await file.getByLabel('Path').fill('nginx.conf')
  await file.getByLabel('Content').fill('events {}')
  await page.getByLabel('Values').fill('DB_PASSWORD=swordfish')
}

const tab = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name, exact: true })

const services = (page: Page) =>
  page
    .getByRole('table', { name: 'Services' })
    .getByRole('row')
    .filter({ has: page.getByRole('cell') })

test('a pasted project is created, deployed, deleted and brought back', async ({
  page,
  podnest,
}) => {
  await newProject(page, podnest)
  await paste(page)
  await page.getByRole('button', { name: 'Create and deploy' }).click()

  await expect(page.getByRole('heading', { name: 'Stack', level: 1 })).toBeVisible()
  await expect(page.getByText('Docker Compose · Pasted in')).toBeVisible()
  await expect(page.getByText(/^Number 1/)).toBeVisible()
  await expect(services(page)).toHaveText([/^db/, /^web/])

  await tab(page, 'Env vars').click()
  await expect(page.getByText('DB_PASSWORD')).toBeVisible()
  await expect(page.getByText('swordfish')).toHaveCount(0)
  const password = page.getByRole('row', { name: /DB_PASSWORD.*Only this Compose project/ })
  await expect(password).toContainText('Build and services')

  await tab(page, 'Deploys').click()
  await page.getByRole('link', { name: 'View logs of deploy 1' }).click()
  // The way back from a deploy leads to this page too.
  await page.getByRole('link', { name: 'Stack', exact: true }).click()
  await expect(tab(page, 'Deploys')).toHaveAttribute('aria-current', 'page')
  await expect(page).toHaveURL(/\/compose\/svc_\w+\/deploys$/)

  await tab(page, 'Settings').click()
  await page.getByRole('button', { name: 'Delete Compose project' }).click()
  const question = page.getByRole('dialog', {
    name: 'Delete the Compose project Stack?',
  })
  await question.getByRole('button', { name: 'Delete Compose project' }).click()
  await expect(page.getByText('Nothing runs here yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await page.getByRole('table').getByRole('link', { name: 'Stack', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Stack', level: 1 })).toBeVisible()
})

test('the file, its files and the pages are changed, and taken back', async ({ page, podnest }) => {
  await newProject(page, podnest)
  await paste(page)
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByText('Not deployed yet.')).toBeVisible()

  await tab(page, 'Backups').click()
  await expect(page.getByText('It has no volumes, so there are no files')).toBeVisible()

  await tab(page, 'Settings').click()
  await expect(page.getByLabel('Compose file', { exact: true })).toHaveCount(0)
  const open = page.getByRole('button', { name: 'Open the Compose file' })
  await open.click()
  const text = page.getByLabel('Compose file', { exact: true })
  await expect(text).toHaveValue(FILE)
  await expect(page.getByLabel('Content')).toHaveValue('events {}')

  await text.fill(FILE.replace('nginx:1.29', 'nginx:1.30'))
  await page.getByRole('button', { name: 'Add page' }).click()
  const first = page.getByRole('group', { name: 'Page 1' })
  await first.getByLabel('Service').fill('website')
  await first.getByLabel('Port').fill('80')
  const save = page.getByRole('button', { name: 'Save settings' })
  await save.click()
  await expect(page.getByRole('alert')).toHaveText('The file has no service website.')
  await first.getByLabel('Service').fill('web')
  await first.getByLabel('Only for this domain').fill('Shop.com')
  await expect(first).toContainText('This project has no such domain yet.')
  await save.click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await expect(first.getByLabel('Only for this domain')).toHaveValue('shop.com')

  await open.click()
  await expect(text).toHaveValue(/nginx:1\.30/)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(first).toBeHidden()
  await open.click()
  await expect(text).toHaveValue(FILE)
})

test('what is wrong with a file is said, and nothing is lost', async ({ page, podnest }) => {
  await newProject(page, podnest)
  await paste(page)
  const text = page.getByLabel('Compose file', { exact: true })
  await text.fill('services: { web: { image: x, privileged: true } }')
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  await expect(text).toHaveAttribute('aria-invalid', 'true')
  await expect(page.getByText(/privileged/).last()).toBeVisible()
  await expect(page.getByLabel('Values')).toHaveValue('DB_PASSWORD=swordfish')
  // A folder of the server needs the owner's yes, which has a field.
  await text.fill('services: { web: { image: x, volumes: ["/mnt/films:/films"] } }')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const folders = page.getByLabel('Folders of the server it may use')
  await expect(folders).toBeVisible()
  await expect(folders).toHaveAttribute('aria-invalid', 'true')
  await folders.fill('/mnt/films')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  const question = page.getByRole('dialog', { name: 'Create it like this?' })
  await expect(question).toContainText('/mnt/films')
  await question.getByRole('button', { name: 'Create anyway' }).click()
  await expect(page.getByRole('heading', { name: 'Stack', level: 1 })).toBeVisible()
})

test('the Compose file is typed like code', async ({ page, podnest }) => {
  await newProject(page, podnest)
  const text = page.getByLabel('Compose file', { exact: true })
  await text.focus()
  await page.keyboard.type('services:')
  await page.keyboard.press('Enter')
  await page.keyboard.press('Tab')
  await page.keyboard.type('web:')
  await page.keyboard.press('Enter')
  await page.keyboard.press('Tab')
  await page.keyboard.type('image: nginx')
  await expect(text).toHaveValue('services:\n  web:\n    image: nginx')
  // Several lines move together, and the browser can take it back.
  await page.keyboard.press('ControlOrMeta+a')
  await page.keyboard.press('Tab')
  await expect(text).toHaveValue('  services:\n    web:\n      image: nginx')
  await page.keyboard.press('ControlOrMeta+z')
  await expect(text).toHaveValue('services:\n  web:\n    image: nginx')
  await page.keyboard.press('Escape')
  await page.keyboard.press('Tab')
  await expect(text).not.toBeFocused()

  await page.getByRole('button', { name: 'Add file' }).click()
  const content = page.getByRole('group', { name: 'File 1' }).getByLabel('Content')
  await content.focus()
  await page.keyboard.press('Tab')
  await page.keyboard.type('a')
  await expect(content).toHaveValue('  a')
})

test('a password that was forgotten is asked for before the first start', async ({
  page,
  podnest,
}) => {
  await newProject(page, podnest)
  await paste(page)
  await page.getByLabel('Values').fill('')
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  const question = page.getByRole('dialog', { name: 'Create it like this?' })
  await expect(question).toContainText('DB_PASSWORD has no value')
  await question.getByRole('button', { name: 'Cancel' }).click()
  // Nobody can write behind an open window.
  await expect(question).toBeHidden()
  await page.getByLabel('Values').fill('DB_PASSWORD=swordfish')
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  await expect(page.getByRole('heading', { name: 'Stack', level: 1 })).toBeVisible()
})

test('a registry for private images is chosen, and taken out again', async ({ page, podnest }) => {
  await newProject(page, podnest)
  await page.getByText('More settings').click()
  await expect(page.getByText(/For private ones, add a registry/)).toBeVisible()
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const answer = await page.request.post(`${podnest.url}/api/v1/connections`, {
    headers: { Origin: podnest.url },
    data: {
      team_id: me.teams[0].id,
      kind: 'registry',
      provider: 'docker_hub',
      name: 'Our Docker Hub',
      settings: { username: 'dana', password: 'hunter2' },
    },
  })
  expect(answer.ok(), await answer.text()).toBe(true)

  await page.reload()
  await paste(page)
  await page.getByText('More settings').click()
  const registry = page.getByLabel('Our Docker Hub', { exact: true })
  await registry.check()
  const base = page.getByLabel('Private base images from Our Docker Hub')
  await base.fill('acme/base')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByText('Not deployed yet.')).toBeVisible()

  await tab(page, 'Settings').click()
  await expect(registry).toBeChecked()
  await expect(base).toHaveValue('acme/base')
  await base.fill('acme/base:1')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByRole('alert')).toContainText('without a version')
  await base.fill('')
  await registry.uncheck()
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await expect(registry).not.toBeChecked()
  await expect(base).toHaveValue('')
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(registry).toBeChecked()
})

test('a scheduled job runs in one of the services', async ({ page, podnest }) => {
  await newProject(page, podnest)
  await paste(page)
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await tab(page, 'Scheduled jobs').click()
  await expect(page.getByText('This project has no scheduled jobs yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Add job' }).click()
  await page.getByLabel('Name').fill('Clean up')
  await page.getByLabel('Service').selectOption('web')
  await page.getByLabel('Command').fill('rm -rf /tmp/old')
  await page.getByRole('button', { name: 'Add job' }).click()
  await expect(page.getByText(/In web · /)).toBeVisible()

  await page.getByRole('button', { name: 'Change Clean up' }).click()
  await expect(page.getByLabel('Service')).toHaveValue('web')
  await page.getByLabel('Service').selectOption('db')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText(/In db · /)).toBeVisible()
})

test('a project from Git is created and its branch is changed', async ({ page, podnest }) => {
  await newProject(page, podnest)
  await page.getByLabel('Name', { exact: true }).fill('Stack')
  await page.getByLabel('Git repository').check()
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/shop')
  await page.getByRole('button', { name: 'Add file' }).click()
  await page.getByLabel('Path', { exact: true }).fill('secret.conf')
  await page.getByLabel('Content').fill('token=swordfish')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByText(/acme\/shop/)).toBeVisible()
  await expect(page.getByText('They are known after the first deploy.')).toBeVisible()

  await tab(page, 'Settings').click()
  await expect(page.getByRole('button', { name: 'Open the Compose file' })).toHaveCount(0)
  await expect(page.getByLabel('Folder of the project')).toBeVisible()
  await page.getByLabel('Branch').fill('next')
  await page.getByLabel('Path of the Compose file').fill('deploy/compose.yml')
  await page.getByLabel('Only if one of these changed').fill('deploy')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await expect(page.getByLabel('Only if one of these changed')).toHaveValue('deploy')
  await tab(page, 'Overview').click()
  await expect(page.getByText(/acme\/shop · next/)).toBeVisible()

  await tab(page, 'Settings').click()
  const open = page.getByRole('button', { name: 'Open its files' })
  await open.click()
  const file = page.getByRole('group', { name: 'File 1' })
  await expect(file.getByLabel('Content')).toHaveValue('token=swordfish')
  await file.getByLabel('Content').fill('token=sesame')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await open.click()
  await expect(file.getByLabel('Content')).toHaveValue('token=sesame')
})

test('a project moves from a pasted file to Git and back', async ({ page, podnest }) => {
  await newProject(page, podnest)
  await paste(page)
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await tab(page, 'Settings').click()
  await page.getByRole('button', { name: 'Take the file from Git instead' }).click()
  await page.getByRole('button', { name: 'Keep it where it is' }).click()
  await expect(page.getByRole('button', { name: 'Open the Compose file' })).toBeVisible()

  await page.getByRole('button', { name: 'Take the file from Git instead' }).click()
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/shop')
  await page.getByLabel('Branch').fill('next')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(page.getByText('Saved. The next deploy uses it.')).toBeVisible()
  await expect(page.getByLabel('Branch')).toHaveValue('next')

  await page.getByRole('button', { name: 'Paste the file in instead' }).click()
  const text = page.getByLabel('Compose file', { exact: true })
  await text.fill('services: { web: { image: "nginx:1.30" } }')
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect(text).toBeHidden()
  await page.getByRole('button', { name: 'Open the Compose file' }).click()
  await expect(text).toHaveValue(/nginx:1\.30/)
  await page.getByRole('button', { name: 'Undo' }).last().click()
  await expect(page.getByLabel('Repository', { exact: true })).toHaveValue('acme/shop')
})

test('each service has a state and a log, and the project is stopped and started', async ({
  page,
  podnest,
}) => {
  await newProject(page, podnest)
  await paste(page)
  // The project is live as soon as it exists.
  await page.route(/\/api\/v1\/services\/svc_\w+$/, async (route) => {
    const response = await route.fetch()
    return route.fulfill({
      response,
      json: { ...(await response.json()), live_deploy_id: 'dep_1' },
    })
  })
  await page.route(/\/api\/v1\/compose\/\w+\/services$/, (route) =>
    route.fulfill({
      json: {
        items: [
          { name: 'db', state: 'running', restarts: 0 },
          { name: 'setup', state: 'failed', exit_code: 3, restarts: 0 },
          {
            name: 'web',
            state: 'running',
            restarts: 2,
            url: 'https://stack.apps.test',
          },
        ],
        next: null,
      },
    }),
  )
  await page.route(/\/api\/v1\/compose\/\w+\/volumes$/, (route) =>
    route.fulfill({
      json: {
        items: [
          { name: 'data', service: 'db', path: '/var/lib/postgresql/data', read_only: false },
          { name: 'data', service: 'web', path: '/backup', read_only: true },
        ],
        next: null,
      },
    }),
  )
  const asked: string[] = []
  await page.route(/\/api\/v1\/services\/\w+\/logs\?/, (route) => {
    const name = new URL(route.request().url()).searchParams.get('service') ?? ''
    asked.push(name)
    const line = {
      at_ms: Date.now(),
      source: name,
      stream: 'out',
      text: `hello from ${name}`,
    }
    return route.fulfill({
      contentType: 'text/event-stream',
      body: `id: 1\ndata: ${JSON.stringify(line)}\n\nevent: end\ndata: {}\n\n`,
    })
  })
  await page.getByRole('button', { name: 'Create without deploying' }).click()

  const items = services(page)
  await expect(items.nth(0)).toContainText('Running')
  await expect(items.nth(1)).toContainText('Ended with exit code 3')
  await expect(items.nth(2)).toContainText('crashed 2 times before')
  await expect(page.getByRole('link', { name: 'Visit' })).toHaveAttribute(
    'href',
    'https://stack.apps.test',
  )
  const volumes = page.getByRole('table', { name: 'Volumes' }).getByRole('row')
  await expect(volumes.nth(1)).toContainText('datadb/var/lib/postgresql/data')
  await expect(volumes.nth(2)).toContainText('/backup (only reads)')

  await page.getByRole('link', { name: 'Log of db' }).click()
  await expect(page.getByText('hello from db')).toBeVisible()
  await page.getByLabel('Service', { exact: true }).selectOption('web')
  await expect(page.getByText('hello from web')).toBeVisible()
  await expect(page.getByText('hello from db')).toHaveCount(0)
  expect(asked).toContain('web')
  // The website comes first when nobody chose.
  await tab(page, 'Overview').click()
  await tab(page, 'Logs').click()
  await expect(page.getByLabel('Service', { exact: true })).toHaveValue('web')

  await tab(page, 'Overview').click()
  await page.getByRole('button', { name: 'Stop', exact: true }).click()
  const question = page.getByRole('dialog', { name: 'Stop Stack?' })
  await question.getByRole('button', { name: 'Stop project' }).click()
  await expect(page.getByText('It is stopped. Its data is still there.')).toBeVisible()
  await page.getByRole('button', { name: 'Start', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Restart', exact: true })).toBeVisible()

  let restarted = ''
  await page.route(/\/api\/v1\/compose\/\w+\/services\/\w+\/restart$/, (route) => {
    restarted = new URL(route.request().url()).pathname
    return route.fulfill({ json: { id: 'svc_1', audit_event_id: 'aud_1' } })
  })
  await page.getByRole('button', { name: 'Restart db' }).click()
  const one = page.getByRole('dialog', { name: 'Restart db?' })
  await one.getByRole('button', { name: 'Restart service' }).click()
  await expect(one).toBeHidden()
  expect(restarted).toContain('/services/db/restart')
})
