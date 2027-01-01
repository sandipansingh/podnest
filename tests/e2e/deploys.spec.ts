import { mkdir, mkdtemp, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { Page } from '@playwright/test'
import { expect, type Podnest, setUp, test } from './podnest.ts'

type Deploy = {
  id: string
  service_id: string
  number: number
  state: string
  live: boolean
  trigger: string
  created_at: number
  [field: string]: unknown
}

/** Calls the real API as the person who is signed in. */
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

/** An app that is saved on the real server. */
async function addApp(page: Page, podnest: Podnest): Promise<string> {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', {
    team_id: me.teams[0].id,
    name: 'Shop',
  })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const service = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
    source: {
      kind: 'git',
      repo: 'https://example.com/shop.git',
      branch: 'main',
    },
  })
  return service.id
}

/** Plays the part of `engine`, which these tests do not run: deploys that got further. */
async function standIn(page: Page, deploys: Deploy[], log: object[] = []) {
  await page.route(/\/api\/v1\/deploys(\?.*)?$/, (route) => {
    const service = new URL(route.request().url()).searchParams.get('service_id')
    const items = deploys.filter((deploy) => !service || deploy.service_id === service)
    return route.fulfill({ json: { items, next: null } })
  })
  await page.route(/\/api\/v1\/deploys\/[^/]+$/, (route) => {
    const deploy = deploys.find(({ id }) => route.request().url().endsWith(id))
    return route.fulfill({ json: deploy })
  })
  // The real app, with the live one of these deploys.
  await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
    const response = await route.fetch()
    const live = deploys.find((deploy) => deploy.live)
    const json = {
      ...(await response.json()),
      live_deploy_id: live?.id ?? null,
    }
    return route.fulfill({ response, json })
  })
  await page.route(/\/api\/v1\/deploys\/[^/]+\/logs$/, (route) =>
    route.fulfill({
      contentType: 'text/event-stream',
      body: [
        ...log.map((line, at) => `id: ${at}\ndata: ${JSON.stringify(line)}\n\n`),
        'event: end\ndata: {}\n\n',
      ].join(''),
    }),
  )
}

const deploy = (service_id: string, number: number, change: Partial<Deploy> = {}): Deploy => ({
  id: `dep_${number}`,
  service_id,
  number,
  state: 'ready',
  live: false,
  trigger: 'push',
  commit_sha: 'a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0',
  commit_message: `Change ${number}`,
  branch: 'main',
  created_at: Date.now() - 600_000,
  started_at: Date.now() - 590_000,
  ready_at: Date.now() - 548_000,
  ...change,
})

/** What the server answers to `plan=true`. */
const preview = (after: object, warnings: string[]) => ({
  plan_id: null,
  change: { before: {}, after, warnings },
})

const state = (page: Page) => page.getByRole('status', { name: 'State of the deploy' })

const line = (text: string, stream = 'out') => ({
  at_ms: Date.now(),
  source: 'build',
  stream,
  text,
})

test('a waiting deploy can be opened and stopped', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  await call(page, 'POST', `/services/${app}/deploys`, {})
  await page.goto(`${podnest.url}/deploys`)
  await page.getByRole('link', { name: /my-shop/ }).click()
  await expect(page.getByRole('heading', { name: 'Deploy 1', exact: true })).toBeVisible()
  await expect(state(page)).toHaveText('Waiting')

  await page.getByRole('button', { name: 'Stop' }).click()
  await expect(state(page)).toHaveText('Stopped')
  await expect(page.getByText('It was stopped by a person.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Stop' })).toHaveCount(0)

  await page.getByRole('button', { name: 'Deploy again' }).click()
  await expect(page.getByRole('heading', { name: 'Deploy 2', exact: true })).toBeVisible()
})

test('a waiting deploy says what it waits for', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const wait = 'Waits for My Blog, deploy 2'
  const waiting = { state: 'queued', waits_for: wait, started_at: null, ready_at: null } as const
  await standIn(page, [deploy(app, 2, waiting), deploy(app, 1, { live: true })])
  await page.goto(`${podnest.url}/deploys/dep_2`)
  await expect(state(page)).toHaveText('Waiting')
  await expect(page.getByText(`${wait}.`)).toBeVisible()
  await page.goto(`${podnest.url}/deploys`)
  await expect(page.getByRole('cell').filter({ hasText: wait }).last()).toContainText('Change 2')
  const { project_id } = await call(page, 'GET', `/services/${app}`)
  await page.goto(`${podnest.url}/projects/${project_id}/apps/${app}/deploys`)
  await expect(page.getByText(wait)).toBeVisible()
})

test('the build log of a waiting deploy is empty', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const { id } = await call(page, 'POST', `/services/${app}/deploys`, {})
  await page.goto(`${podnest.url}/deploys/${id}`)
  const log = page.getByRole('region', { name: 'Build log' })
  await expect(log.getByText('Nothing was written yet')).toBeVisible()
  await expect(log.getByText('Planned')).toHaveCount(0)
})

test('a person sees why a deploy failed, and what visitors see now', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const reason =
    'The app stopped right after it started with exit code 1. Its last lines:\nboom\n  at x'
  await standIn(
    page,
    [
      deploy(app, 3, {
        state: 'failed',
        failed_step: 'starting',
        reason,
        ready_at: null,
      }),
      deploy(app, 2, { live: true }),
      deploy(app, 1),
    ],
    [line('npm run build'), line('<b>boom</b>', 'err')],
  )
  await page.goto(`${podnest.url}/deploys/dep_3`)
  await expect(state(page)).toHaveText('Failed')
  await expect(page.getByText('It could not start')).toBeVisible()
  await expect(page.getByText('exit code 1')).toBeVisible()
  expect(await page.locator('pre').innerText()).toBe('boom\n  at x')
  const steps = page.getByRole('list', { name: 'Steps' }).getByRole('listitem')
  await expect(steps).toHaveText([
    'Wait for its turn(done)',
    'Build(done)',
    'Start(failed here)',
    'Wait for an answer(to come)',
    'Ready(to come)',
  ])
  await expect(page.getByRole('region', { name: 'Build log' })).toContainText('<b>boom</b>')
  await expect(page.getByRole('button', { name: 'Go back to this deploy' })).toHaveCount(0)
  await page.getByRole('link', { name: 'deploy 2' }).click()
  await expect(state(page)).toHaveText('Live')
})

test('a person goes back to an earlier deploy', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const deploys = [deploy(app, 2, { live: true }), deploy(app, 1)]
  await standIn(page, deploys)
  let asked: unknown
  await page.route('**/api/v1/deploys/dep_1/rollback?plan=true', (route) =>
    route.fulfill({
      json: preview({}, ['Shop DB has another structure now.']),
    }),
  )
  await page.route('**/api/v1/deploys/dep_1/rollback', (route) => {
    asked = route.request().postDataJSON()
    return route.fulfill({ json: { id: 'dep_1', audit_event_id: 'evt_1' } })
  })
  await page.goto(`${podnest.url}/deploys/dep_1`)
  await page.getByRole('button', { name: 'Go back to this deploy' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('deploy 1 of my-shop')
  await expect(question).toContainText('Shop DB has another structure now.')
  await question.getByRole('button', { name: 'Go back' }).click()

  await expect(page.getByText('Going back to this deploy')).toBeVisible()
  expect(asked).toEqual({})
  deploys[0]!.live = false
  deploys[1]!.live = true
  await expect(state(page)).toHaveText('Live')
  await expect(page.getByText('Going back to this deploy')).toHaveCount(0)
})

test('a person sees what is lost before the database goes back too', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  await standIn(page, [deploy(app, 2, { live: true }), deploy(app, 1)])
  let answer: { status: number; json: object } = {
    status: 409,
    json: { error: { code: 'conflict', message: 'There is no copy of Shop DB.' } },
  }
  await page.route('**/api/v1/deploys/dep_1/rollback?plan=true', (route) =>
    route.request().postDataJSON().with_database
      ? route.fulfill(answer)
      : route.fulfill({ json: preview({}, []) }),
  )
  let asked: unknown
  await page.route('**/api/v1/deploys/dep_1/rollback', (route) => {
    asked = route.request().postDataJSON()
    return route.fulfill({ json: { id: 'dep_1', audit_event_id: 'evt_1' } })
  })
  await page.goto(`${podnest.url}/deploys/dep_1`)
  await page.getByRole('button', { name: 'Go back to this deploy' }).click()
  const question = page.getByRole('dialog')
  const box = question.getByRole('checkbox', { name: 'Bring the database back too' })
  await expect(box).not.toBeChecked()

  // Without a copy it cannot be done.
  await box.check()
  await expect(question).toContainText('There is no copy of Shop DB.')
  await expect(question.getByRole('button', { name: /^Go back/ })).toBeDisabled()

  await box.uncheck()
  await expect(question.getByRole('button', { name: /^Go back/ })).toBeEnabled()
  const warning = 'A fresh copy of the data that is there now is made first.'
  answer = {
    status: 200,
    json: preview(
      { database: 'Shop DB', data_from: Date.UTC(2027, 0, 4, 9), size_bytes: 2_500_000 },
      [warning],
    ),
  }
  await box.check()
  await expect(question).toContainText('Shop DB gets its data from')
  await expect(question).toContainText('2027')
  await expect(question).toContainText('(2.5 MB). What was saved later is lost.')
  await expect(question).toContainText(warning)
  await question.getByRole('button', { name: 'Go back and replace the data' }).click()
  await expect(page.getByText('The app is offline until that is done.')).toBeVisible()
  expect(asked).toEqual({ with_database: true })
})

test('the page follows a deploy until it is live', async ({ page, podnest }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  const app = await addApp(page, podnest)
  const running = deploy(app, 1, { state: 'building', ready_at: null })
  await standIn(page, [running], [line('step 1')])
  await page.goto(`${podnest.url}/deploys/dep_1`)
  await expect(state(page)).toHaveText('Building')
  await expect(page.getByRole('listitem').filter({ hasText: 'Build' })).toHaveAttribute(
    'aria-current',
    'step',
  )
  // Only what changes while someone looks answers with a small motion.
  const popped = () =>
    page
      .locator('main span')
      .evaluateAll(
        (all) => all.filter((one) => getComputedStyle(one).animationName === 'pop').length,
      )
  expect(await popped()).toBe(0)
  running.state = 'starting'
  await expect(state(page)).toHaveText('Starting')
  // The step that is done, the one that began, and the status.
  expect(await popped()).toBe(3)
  await page.emulateMedia({ reducedMotion: 'reduce' })
  expect(await popped()).toBe(0)
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  Object.assign(running, { state: 'ready', live: true, ready_at: Date.now() })
  await expect(state(page)).toHaveText('Live')
  // Read again from its start, without showing a line twice.
  await expect(page.getByText('step 1')).toHaveCount(1)
})

test('long texts do not make the page wider than the screen', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const long = 'x'.repeat(400)
  const failed = {
    state: 'failed',
    reason: long,
    commit_message: 'many words '.repeat(40) + long,
  }
  await standIn(page, [deploy(app, 1, failed)], [line(long)])
  for (const width of [1200, 390]) {
    await page.setViewportSize({ width, height: 800 })
    for (const path of ['/deploys', '/deploys/dep_1']) {
      await page.goto(podnest.url + path)
      await expect(page.getByText('many words').filter({ visible: true }).first()).toBeVisible()
      if (path !== '/deploys') await expect(page.getByText(long, { exact: true })).toHaveCount(2)
      const tooWide = await page.evaluate(() => document.body.scrollWidth > window.innerWidth)
      expect(tooWide, `${path} at ${width}`).toBe(false)
      if (path === '/deploys') continue
      // A phone has no room for the whole way back, only for the page before.
      const trail = page.getByRole('navigation', { name: 'Breadcrumb' })
      await expect(trail.getByRole('link')).toHaveCount(width < 768 ? 1 : 3)
    }
  }
})

test('the tab of an app offers to resume after going back', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  await standIn(page, [deploy(app, 2), deploy(app, 1, { live: true })])
  let paused: number | null = Date.now()
  await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
    const response = await route.fetch()
    const json = { ...(await response.json()), auto_deploy_paused_at: paused }
    return route.fulfill({ response, json })
  })
  let asked: unknown
  await page.route('**/api/v1/services/*/resume', (route) => {
    asked = route.request().postDataJSON()
    paused = null
    return route.fulfill({ json: { id: app, audit_event_id: 'evt_1' } })
  })
  await page.goto(`${podnest.url}/deploys/dep_2`)
  // Whoever pressed Deploy lands here, and has to know why visitors do not see it.
  await expect(page.getByText('Automatic deploys are paused')).toBeVisible()
  const trail = page.getByRole('navigation', { name: 'Breadcrumb' })
  await trail.getByRole('link', { name: 'my-shop' }).click()
  await expect(page.getByRole('list', { name: 'Now' })).toContainText('Change 1')
  const history = page.getByRole('region', { name: 'History' })
  await expect(history).toContainText('Change 2')
  await expect(history.getByRole('link', { name: 'Open deploy 2' })).toBeVisible()
  await page.getByRole('button', { name: 'Resume and publish the newest' }).click()
  await expect(page.getByText('Automatic deploys are paused')).toHaveCount(0)
  expect(asked).toEqual({ publish_newest: true })
})

test('an app without deploys says so', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/deploys`)
  await expect(page.getByText('There are no deploys yet.')).toBeVisible()
})

test('a person switches on a copy of the database for each new version', async ({
  page,
  podnest,
}) => {
  const app = await addApp(page, podnest)
  const { project_id } = await call(page, 'GET', `/services/${app}`)
  const name = 'Save the database before each new version'
  for (const wanted of [true, false]) {
    await page.goto(`${podnest.url}/projects/${project_id}/apps/${app}/settings`)
    await page.getByRole('checkbox', { name }).setChecked(wanted)
    await page.getByRole('button', { name: 'Save settings' }).click()
    await expect
      .poll(async () => (await call(page, 'GET', `/services/${app}`)).settings.save_database)
      .toBe(wanted)
  }
})

test('a new version may go back by itself, which needs the request log', async ({
  page,
  podnest,
}) => {
  const app = await addApp(page, podnest)
  const { project_id } = await call(page, 'GET', `/services/${app}`)
  await call(page, 'PUT', `/services/${app}/request-logs`, { on: false })
  await page.goto(`${podnest.url}/projects/${project_id}/apps/${app}/settings`)
  const undo = page.getByRole('checkbox', {
    name: 'Go back by itself when visitors get errors',
  })
  await expect(undo).not.toBeChecked()
  const off = page.getByText('The request log of this app is off')
  await expect(off).toHaveCount(0)
  await undo.check()
  await expect(off).toBeVisible()
  await page.getByRole('button', { name: 'Switch the request log on' }).click()
  await expect(off).toHaveCount(0)
  expect((await call(page, 'GET', `/services/${app}/request-logs`)).on).toBe(true)

  // Switching the log on kept what was not saved yet.
  await expect(undo).toBeChecked()
  const saved = async () => (await call(page, 'GET', `/services/${app}`)).settings.undo_on_errors
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect.poll(saved).toBe(true)
  await page.reload()
  await expect(undo).toBeChecked()
  await undo.uncheck()
  await page.getByRole('button', { name: 'Save settings' }).click()
  await expect.poll(saved).toBe(false)
})

test('the pause says why it is there', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const { project_id } = await call(page, 'GET', `/services/${app}`)
  const why = [
    ['went_back', 'dep_1', 'Someone went back to an earlier deploy.'],
    ['from_the_start', 'dep_1', 'New versions are built, but visitors do not see them'],
    ['from_the_start', null, 'The first one goes live when you press Deploy'],
  ] as const
  for (const [auto_deploy_paused_why, live, text] of why) {
    await standIn(page, live ? [deploy(app, 1, { live: true })] : [])
    await page.route(/\/api\/v1\/services\/[^/]+$/, async (route) => {
      const response = await route.fetch()
      const json = {
        ...(await response.json()),
        live_deploy_id: live,
        auto_deploy_paused_at: Date.now(),
        auto_deploy_paused_why,
      }
      return route.fulfill({ response, json })
    })
    await page.goto(`${podnest.url}/projects/${project_id}/apps/${app}/deploys`)
    await expect(page.getByText('Automatic deploys are paused')).toBeVisible()
    await expect(page.getByText(text)).toBeVisible()
  }
})

test('a person sees that Podnest went back by itself, and why', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const why = '24 of 60 requests to this version ended in a server error.'
  const reason = `${why} With the version before it was 1 of 410. So Podnest went back to deploy #2. The next deploy goes live as usual.`
  const live_at = Date.now() - 540_000
  await standIn(page, [
    deploy(app, 3, { live_at, reason }),
    deploy(app, 2, { live: true, live_at }),
    deploy(app, 1, { live_at }),
  ])
  await page.goto(`${podnest.url}/deploys`)
  const row = page.getByRole('row').filter({ hasText: 'Deploy 3' })
  await expect(row).toContainText('Undone')
  await expect(row).toContainText('Visitors got errors')

  const { project_id } = await call(page, 'GET', `/services/${app}`)
  await page.goto(`${podnest.url}/projects/${project_id}/apps/${app}/deploys`)
  const undone = page.getByRole('region', { name: 'History' }).getByRole('listitem').first()
  await expect(undone).toContainText('Undone')
  await expect(undone).toContainText('Visitors got errors')
  await undone.getByRole('link', { name: 'Open deploy 3' }).click()

  await expect(state(page)).toHaveText('Undone')
  await expect(page.getByRole('main').getByText(why)).toBeVisible()
  await expect(page.getByRole('link', { name: 'Deploy 2' })).toBeVisible()
})

test('a deploy can be built again without the cache', async ({ page, podnest }) => {
  const app = await addApp(page, podnest)
  const { id } = await call(page, 'POST', `/services/${app}/deploys`, {})
  await call(page, 'POST', `/deploys/${id}/cancel`)
  await page.goto(`${podnest.url}/deploys/${id}`)
  const asked = page.waitForRequest((one) => one.url().endsWith(`/services/${app}/deploys`))
  await page.getByRole('button', { name: 'Build again without cache' }).click()
  expect((await asked).postDataJSON()).toMatchObject({ no_cache: true })
  await expect(page.getByRole('heading', { name: 'Deploy 2', exact: true })).toBeVisible()
})

test('a folder on this computer becomes an app, and other files deploy it again', async ({
  browserName,
  page,
  podnest,
}) => {
  const folder = join(await mkdtemp(join(tmpdir(), 'podnest-files-')), 'my-site')
  await mkdir(join(folder, 'node_modules/left'), { recursive: true })
  await writeFile(join(folder, 'index.html'), '<h1>Hello</h1>')
  await writeFile(join(folder, '.gitignore'), '*.log')
  await writeFile(join(folder, 'debug.log'), 'x')
  await writeFile(join(folder, '.env'), 'KEY=secret')
  await writeFile(join(folder, 'node_modules/left/index.js'), 'x')

  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const team_id = me.teams[0].id
  const project = await call(page, 'POST', '/projects', { team_id, name: 'Shop' })
  await page.goto(`${podnest.url}/projects/${project.id}/new-app`)
  await page.getByRole('radio', { name: 'Your files' }).check()
  await page.getByLabel('Name', { exact: true }).fill('site')
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  await expect(page.getByText('Choose the files of the app first.')).toBeVisible()

  await page.getByLabel('Folder to deploy').setInputFiles(folder)
  await expect(page.getByText('my-site')).toBeVisible()
  await expect(page.getByText('2 files, 1 KB')).toBeVisible()
  // Safari keeps every file back whose name begins with a dot, so here `debug.log` is the second.
  const about = browserName === 'webkit' ? /^Safari leaves out files/ : /^\.env stays on this/
  await expect(page.getByText(about)).toBeVisible()
  await page.getByRole('button', { name: 'Create and deploy' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'site' })).toBeVisible()

  // The real server has taken it, and engine would build it now.
  await page.getByRole('link', { name: 'Deploys', exact: true }).last().click()
  await expect(page.getByText('Deploy 1', { exact: false }).first()).toBeVisible()

  // Dropped anywhere on the page.
  const dropped = await page.evaluateHandle(() => {
    const data = new DataTransfer()
    data.items.add(new File(['<h1>Hello again</h1>'], 'index.html'))
    return data
  })
  await page.dispatchEvent('h1', 'dragover', { dataTransfer: dropped })
  await expect(page.getByText('Let go to choose this')).toBeVisible()
  await page.dispatchEvent('h1', 'drop', { dataTransfer: dropped })
  await expect(page.getByText('1 file, 1 KB')).toBeVisible()
  await page.getByRole('button', { name: 'Deploy these files' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Deploy 2' })).toBeVisible()
})
