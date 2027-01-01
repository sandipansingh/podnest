import type { Page } from '@playwright/test'
import { expect, owner, type Podnest, setUp, test } from './podnest.ts'

type File = { name: string; kind: string; size_bytes: number; changed_at: number }

const entry = (name: string, kind = 'file', size_bytes = 5): File => ({
  name,
  kind,
  size_bytes,
  changed_at: 1_767_000_000_000,
})

/** An app that is saved on the real server. Ends on one of its tabs. */
async function openApp(page: Page, podnest: Podnest, tab: string) {
  await setUp(page, podnest)
  const path = await page.evaluate(async () => {
    const call = async (path: string, body?: object) => {
      const answer = await fetch(`/api/v1${path}`, {
        ...(body && {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify(body),
        }),
      })
      if (!answer.ok) throw new Error(`${path}: ${await answer.text()}`)
      return answer.json()
    }
    const me = await call('/me')
    const project = await call('/projects', { team_id: me.teams[0].id, name: 'Shop' })
    const environments = await call(`/environments?project_id=${project.id}`)
    const app = await call('/services', {
      environment_id: environments.items[0].id,
      kind: 'app',
      name: 'my-shop',
      source: { kind: 'image', repo: 'busybox' },
    })
    return `/projects/${project.id}/apps/${app.id}`
  })
  await page.goto(`${podnest.url}${path}/${tab}`)
}

/** Plays the part of `engine` for the files of one volume. */
async function standIn(
  page: Page,
  folders: Record<string, File[]>,
  contents: Record<string, Buffer>,
) {
  const volume = { id: 'vol_1', name: 'data', mount_path: '/data', kind: 'volume' }
  await page.route(/\/services\/[^/]+\/volumes$/, (route) =>
    route.fulfill({ json: { items: [volume], next: null } }),
  )
  const written: { path: string; text: string }[] = []
  const done = { id: 'vol_1', done: true, audit_event_id: 'aud_1' }
  const split = (path: string) =>
    [path.split('/').slice(0, -1).join('/'), path.split('/').at(-1)!] as [string, string]
  const put = (path: string, file: File) => {
    const [folder, name] = split(path)
    folders[folder] = [...folders[folder]!.filter((it) => it.name !== name), { ...file, name }]
  }
  await page.route(/\/services\/[^/]+\/files\/content\?/, (route) => {
    const path = new URL(route.request().url()).searchParams.get('path')!
    if (route.request().method() === 'PUT') {
      if (path.endsWith('bad.txt')) {
        const error = { code: 'conflict', message: 'The disk is full.' }
        return route.fulfill({ status: 409, json: { error } })
      }
      contents[path] = route.request().postDataBuffer() ?? Buffer.alloc(0)
      written.push({ path, text: contents[path].toString() })
      put(path, entry(path))
      return route.fulfill({ json: done })
    }
    const headers = { 'content-disposition': 'attachment' }
    return route.fulfill({ body: contents[path], headers, contentType: 'application/octet-stream' })
  })
  await page.route(/\/services\/[^/]+\/files\/(folder|rename)$/, (route) => {
    const { path, name } = route.request().postDataJSON()
    const [folder, old] = split(path)
    const taken = name === undefined ? old : name
    if (folders[folder]!.some((it) => it.name === taken)) {
      const error = { code: 'conflict', message: 'There is already something with this name.' }
      return route.fulfill({ status: 409, json: { error } })
    }
    const now = folders[folder]!.find((it) => it.name === old) ?? entry(old, 'folder')
    folders[folder] = folders[folder]!.filter((it) => it.name !== old)
    put(folder ? `${folder}/${taken}` : taken, now)
    return route.fulfill({ json: done })
  })
  await page.route(/\/services\/[^/]+\/files(\?.*)?$/, (route) => {
    const request = route.request()
    if (request.method() === 'GET') {
      const path = new URL(request.url()).searchParams.get('path')!
      return route.fulfill({ json: { items: folders[path], complete: true } })
    }
    if (request.method() === 'POST') {
      const { path, content_base64 } = request.postDataJSON()
      if (path.startsWith('no/')) {
        const error = { code: 'not_found', message: 'This folder was not found.' }
        return route.fulfill({ status: 404, json: { error } })
      }
      contents[path] = Buffer.from(content_base64, 'base64')
      written.push({ path, text: contents[path].toString() })
      put(path, entry(path))
      return route.fulfill({ json: done })
    }
    const [folder, name] = split(new URL(request.url()).searchParams.get('path')!)
    folders[folder] = folders[folder]!.filter((it) => it.name !== name)
    return route.fulfill({ json: done })
  })
  return written
}

test('a person looks through folders and changes a file', async ({ page, podnest }) => {
  const written = await standIn(
    page,
    {
      '': [entry('conf', 'folder'), entry('logo.png', 'file', 2048), entry('up', 'link')],
      conf: [entry('app.env')],
    },
    { 'conf/app.env': Buffer.from('A=1\r\nB=2\r\n'), 'logo.png': Buffer.from([0xff, 0, 1]) },
  )
  await openApp(page, podnest, 'files')
  await expect(page.getByText('2.0 KB')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Open up' })).toHaveCount(0)

  const download = page.waitForEvent('download')
  await page.getByRole('link', { name: 'Download logo.png' }).click()
  expect((await download).suggestedFilename()).toBe('logo.png')
  await page.getByRole('button', { name: 'Open logo.png' }).click()
  await expect(page.getByText('This file cannot be changed here')).toBeVisible()
  await page.getByRole('button', { name: 'All files' }).click()

  await page.getByRole('button', { name: 'conf/' }).click()
  await page.getByRole('button', { name: 'Open app.env' }).click()
  await page.getByLabel('Content').fill('A=1\nB=3\n')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('button', { name: 'Open app.env' })).toBeVisible()
  // It keeps the line ends that the file had.
  expect(written).toEqual([{ path: 'conf/app.env', text: 'A=1\r\nB=3\r\n' }])

  await page.getByRole('button', { name: 'New file' }).click()
  await page.getByLabel('Name').fill('new.txt')
  await page.getByLabel('Content').fill('hello')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('button', { name: 'Open new.txt' })).toBeVisible()
  expect(written.at(-1)).toEqual({ path: 'conf/new.txt', text: 'hello' })
})

test('replacing and deleting ask first', async ({ page, podnest }) => {
  const written = await standIn(page, { '': [entry('a.txt'), entry('old', 'folder')] }, {})
  await openApp(page, podnest, 'files')
  const upload = page.getByLabel('Files to upload')
  await upload.setInputFiles({ name: 'b.txt', mimeType: 'text/plain', buffer: Buffer.from('b') })
  await expect(page.getByRole('button', { name: 'Open b.txt' })).toBeVisible()
  await upload.setInputFiles({ name: 'a.txt', mimeType: 'text/plain', buffer: Buffer.from('new') })
  await expect(page.getByRole('heading', { name: 'Replace a.txt?' })).toBeVisible()
  expect(written.map(({ path }) => path)).toEqual(['b.txt'])
  await page.getByRole('button', { name: 'Replace file' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(written.at(-1)).toEqual({ path: 'a.txt', text: 'new' })
  await page.getByRole('button', { name: 'Delete old' }).click()
  await expect(page.getByText('Everything in it is deleted too.')).toBeVisible()
  await page.getByRole('button', { name: 'Delete folder' }).click()
  await expect(page.getByRole('button', { name: 'old/' })).toHaveCount(0)
})

test('several files go up, and folders and names change', async ({ page, podnest }) => {
  const written = await standIn(page, { '': [entry('a.txt'), entry('b.txt')] }, {})
  await openApp(page, podnest, 'files')
  const file = (name: string) => ({ name, mimeType: 'text/plain', buffer: Buffer.from(name) })
  const upload = page.getByLabel('Files to upload')
  await upload.setInputFiles([file('a.txt'), file('b.txt'), file('c.txt')])
  await expect(page.getByRole('heading', { name: 'Replace 2 files?' })).toBeVisible()
  await expect(page.getByText('These are there already: a.txt, b.txt.')).toBeVisible()
  expect(written).toEqual([])
  await page.getByRole('button', { name: 'Replace files' }).click()
  await expect(page.getByRole('button', { name: 'Open c.txt' })).toBeVisible()
  expect(written.map(({ text }) => text)).toEqual(['a.txt', 'b.txt', 'c.txt'])

  // What came before one that fails stays, and the rest is not sent.
  await upload.setInputFiles([file('d.txt'), file('bad.txt'), file('e.txt')])
  await expect(page.getByRole('alert')).toHaveText('bad.txt: The disk is full.')
  await expect(page.getByRole('button', { name: 'Open d.txt' })).toBeVisible()
  expect(written.map(({ path }) => path)).not.toContain('e.txt')

  await page.getByRole('button', { name: 'New folder' }).click()
  await page.getByRole('textbox', { name: 'Name' }).fill('pictures')
  await page.getByRole('button', { name: 'Create folder' }).click()
  await expect(page.getByRole('button', { name: 'pictures/' })).toBeVisible()
  await page.getByRole('button', { name: 'Rename pictures' }).click()
  await page.getByRole('textbox', { name: 'Name' }).fill('a.txt')
  await page.getByRole('button', { name: 'Rename', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText('already something with this name')
  await page.getByRole('textbox', { name: 'Name' }).fill('films')
  await page.getByRole('button', { name: 'Rename', exact: true }).click()
  await expect(page.getByRole('button', { name: 'films/' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'pictures/' })).toHaveCount(0)
})

test('without a volume or a running container the tabs say so', async ({ page, podnest }) => {
  await page.route(/\/services\/[^/]+\/containers$/, (route) =>
    route.fulfill({ json: { items: [], next: null } }),
  )
  await openApp(page, podnest, 'files')
  // The real server answers this one.
  await expect(page.getByText('This app has no volume.')).toBeVisible()
  await page.getByRole('link', { name: 'Terminal' }).click()
  await expect(page.getByText('This app is not running')).toBeVisible()
})

const container = (name: string, created_at: number) => ({
  id: name,
  name,
  image: 'busybox',
  running: true,
  status: 'Up 3 hours',
  environment_id: 'env_1',
  created_at,
})

test('a terminal shows colors, takes what is typed and says why it ends', async ({
  page,
  podnest,
}) => {
  await page.route(/\/services\/[^/]+\/containers$/, (route) =>
    route.fulfill({ json: { items: [container('old', 1), container('live', 2)], next: null } }),
  )
  const problems: string[] = []
  page.on('pageerror', (error) => problems.push(error.message))
  let refuse = false
  let atOnce = false
  let typed = ''
  let sizes = 0
  let address = ''
  let leave = () => {}
  const refused: string[] = []
  page.on('console', (message) => {
    if (message.text().includes('Content Security Policy')) refused.push(message.text())
  })
  await page.routeWebSocket(/\/terminal\?/, (socket) => {
    address = socket.url()
    if (refuse) {
      socket.send(JSON.stringify({ error: 'This image has no shell, so it has no terminal.' }))
      void socket.close()
      return
    }
    if (atOnce) {
      socket.send(Buffer.from('This account is not available.\r\n'))
      void socket.close()
      return
    }
    leave = () => void socket.close({ code: 1000 })
    socket.send(
      Buffer.from(
        '\x1b[38;2;1;200;3mgreen\x1b[0m \x1b[31mred\x1b[0m \x1b[38;2;1;200;3m漢\x1b[0m \x1b[30mblack\x1b[0m $ ',
      ),
    )
    socket.onMessage((message) => {
      if (typeof message === 'string') sizes += Object.keys(JSON.parse(message)).length
      else typed += message.toString()
    })
  })
  await openApp(page, podnest, 'terminal')
  await page.getByRole('button', { name: 'Open terminal' }).click()
  const color = (text: string) =>
    page
      .locator('.xterm-rows span', { hasText: text })
      .first()
      .evaluate((element) => getComputedStyle(element).color)
  await expect.poll(() => color('green')).toBe('rgb(1, 200, 3)')
  // A letter from another font always gets a spacing, which must not cost it its color.
  expect(await color('漢')).toBe('rgb(1, 200, 3)')
  // One of the usual colors, which come from a style sheet.
  expect(await color('red')).not.toBe(
    await page.evaluate(() => getComputedStyle(document.body).color),
  )
  expect(new URL(address).searchParams.get('container')).toBe('live')
  expect(Number(new URL(address).searchParams.get('columns'))).toBeGreaterThan(60)

  await page.keyboard.type('ls ü')
  await page.keyboard.press('Enter')
  await expect.poll(() => typed).toBe('ls ü\r')

  // Black on the dark page would be invisible.
  const [r = 0, g = 0, b = 0] = (await color('black')).match(/\d+/g)!.map(Number)
  expect(r + g + b).toBeGreaterThan(300)

  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
  const copied = () => page.evaluate(() => navigator.clipboard.readText())
  // The terminal has a layer over the text, so the click goes to the place and not to the text.
  const choose = async (word: string) => {
    const box = await page.locator('.xterm-rows span', { hasText: word }).first().boundingBox()
    await page.mouse.dblclick(box!.x + box!.width / 2, box!.y + box!.height / 2)
  }
  await choose('green')
  await page.keyboard.press('Control+Shift+C')
  await expect.poll(copied).toBe('green')
  await choose('red')
  await page.keyboard.press('Control+c')
  await expect.poll(copied).toBe('red')
  expect(typed).toBe('ls ü\r')
  // Nothing is selected any more, so now it stops the program.
  await page.keyboard.press('Control+c')
  await expect.poll(() => typed).toBe('ls ü\r\x03')
  // Without HTTPS the browser has no clipboard.
  await page.evaluate(() =>
    Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true }),
  )
  await choose('green')
  await page.keyboard.press('Control+c')
  await page.evaluate(() => Reflect.deleteProperty(navigator, 'clipboard'))
  await expect.poll(copied).toBe('green')
  expect(typed).toBe('ls ü\r\x03')
  const before = sizes
  await page.setViewportSize({ width: 700, height: 700 })
  await expect.poll(() => sizes).toBeGreaterThan(before)

  leave()
  await expect(page.getByRole('button', { name: 'Open terminal' })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
  refuse = true
  await page.getByLabel('Container').selectOption('old')
  await page.getByRole('button', { name: 'Open terminal' }).click()
  await expect(page.getByRole('alert')).toHaveText(
    'This image has no shell, so it has no terminal.',
  )
  expect(new URL(address).searchParams.get('container')).toBe('old')

  refuse = false
  atOnce = true
  await page.getByRole('button', { name: 'Open terminal' }).click()
  await expect(page.getByRole('alert')).toHaveText(
    'The terminal closed right after it opened. The last it said: This account is not available.',
  )
  expect(problems).toEqual([])
  // Also after other sizes, the browser never had to refuse a style.
  expect(refused).toEqual([])
})

const appTerminal = async (page: Page, podnest: Podnest) => {
  await page.route(/\/services\/[^/]+\/containers$/, (route) =>
    route.fulfill({ json: { items: [container('live', 1)], next: null } }),
  )
  const sockets: { join: string; keep: string; typed: string; closed?: number }[] = []
  let shown = ''
  let ended = false
  let lose = () => {}
  await page.routeWebSocket(/\/services\/[^/]+\/terminal\?/, (socket) => {
    const query = new URL(socket.url()).searchParams
    const [join, keep] = [query.get('join') ?? '', query.get('keep')!]
    const one: (typeof sockets)[number] = { join, keep, typed: '' }
    sockets.push(one)
    lose = () => void socket.close({ code: 1001 })
    socket.onClose((code) => (one.closed = code ?? 1005))
    socket.onMessage((message) => {
      if (typeof message !== 'string') one.typed += message.toString()
    })
    if (ended) {
      socket.send(JSON.stringify({ error: 'This terminal has ended.', code: 'ended' }))
      return void socket.close({ code: 1000 })
    }
    if (join) {
      socket.send(JSON.stringify({ history: true }))
      return socket.send(Buffer.from(shown))
    }
    socket.send(Buffer.from('$ '))
  })
  await openApp(page, podnest, 'terminal')
  const parts = page.getByRole('navigation', { name: 'Parts', exact: true })
  return {
    sockets,
    rows: page.locator('.xterm-rows'),
    lose: () => lose(),
    end: () => (ended = true),
    show: (text: string) => (shown = text),
    go: (name: string) => parts.getByRole('link', { name, exact: true }).click(),
    open: () => page.getByRole('button', { name: 'Open terminal' }).click(),
  }
}

test('the terminal of an app is there again after a look at another page', async ({
  page,
  podnest,
}) => {
  const { sockets, rows, go, open, show, end } = await appTerminal(page, podnest)
  // Nothing can run in it yet, so it ends with its page.
  await open()
  await expect(rows).toContainText('$')
  await go('Settings')
  await expect.poll(() => sockets[0]!.closed).toBe(4000)
  await go('Terminal')
  await open()
  await expect(rows).toContainText('$')
  expect(sockets[1]!.keep).toMatch(/^[0-9a-f]{32}$/)
  expect(sockets[1]!.keep).not.toBe(sockets[0]!.keep)

  await page.keyboard.type('sleep 60')
  await go('Settings')
  await expect(page).toHaveURL(/\/settings$/)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect.poll(() => sockets[1]!.closed).not.toBeUndefined()
  expect(sockets[1]!.closed).not.toBe(4000)

  // The old text asks the terminal where its cursor is. An answer would land in the shell.
  show('$ sleep 60\r\ndone\r\n\x1b[6n$ ')
  await go('Terminal')
  await expect(rows).toContainText('done')
  expect(sockets[2]).toMatchObject({ join: 'true', keep: sockets[1]!.keep })
  await page.keyboard.type('ls')
  await expect.poll(() => sockets[2]!.typed).toBe('ls')

  // Also after the page is loaded again. The browser asks, because it could be closing.
  page.once('dialog', (dialog) => void dialog.accept())
  await page.reload()
  await expect(rows).toContainText('done')
  expect(sockets[3]).toMatchObject({ join: 'true', keep: sockets[1]!.keep })

  await page.getByRole('button', { name: 'Close terminal' }).click()
  await expect.poll(() => sockets[3]!.closed).toBe(4000)
  await go('Settings')
  await go('Terminal')
  await open()
  await expect(rows).toContainText('$')
  expect(sockets[4]!.join).toBe('')

  await page.keyboard.type('x')
  await go('Settings')
  end()
  await go('Terminal')
  await expect(page.getByRole('alert')).toHaveText('This terminal has ended.')
  await go('Settings')
  await go('Terminal')
  await expect(page.getByRole('button', { name: 'Open terminal' })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('the terminal of an app comes back after a lost connection', async ({ page, podnest }) => {
  const { sockets, rows, open, show, lose } = await appTerminal(page, podnest)
  await open()
  await expect(rows).toContainText('$')
  await page.keyboard.type('a')
  await expect.poll(() => sockets[0]!.typed).toBe('a')
  show('$ still here')
  lose()
  await expect(page.getByText('Connection lost. Trying again.')).toBeVisible()
  await expect(rows).toContainText('still here')
  await expect(page.getByText('Connection lost. Trying again.')).toHaveCount(0)
  // Only what is there now, not twice.
  await expect(rows).not.toContainText('$ $')
  await page.keyboard.type('b')
  await expect.poll(() => sockets[1]!.typed).toBe('b')
  expect(sockets).toHaveLength(2)
})

test('leaving a server terminal in which somebody typed asks first', async ({ page, podnest }) => {
  let closed = 0
  await page.route(/\/servers\/[^/]+\/terminal-access$/, (route) =>
    route.fulfill({ json: { on: true } }),
  )
  await page.routeWebSocket(/\/terminal\?/, (socket) => {
    socket.send(Buffer.from('$ '))
    socket.onClose(() => closed++)
  })
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers`)
  await page
    .getByRole('row', { name: /Podnest runs here/ })
    .getByRole('link')
    .click()
  const parts = page.getByRole('navigation', { name: 'Parts of the server' })
  const go = (name: string) => parts.getByRole('link', { name, exact: true }).click()
  await go('Terminal')
  const question = page.getByRole('dialog', { name: 'Leave the terminal?' })
  const rows = page.locator('.xterm-rows')

  // Nothing can run in it yet, so nothing is lost.
  await page.getByRole('button', { name: 'Open terminal' }).click()
  await expect(rows).toContainText('$')
  await go('Containers')
  await expect(page).toHaveURL(/\/containers$/)
  await expect(question).toHaveCount(0)
  await expect.poll(() => closed).toBe(1)

  await go('Terminal')
  await page.getByRole('button', { name: 'Open terminal' }).click()
  await expect(rows).toContainText('$')
  await page.keyboard.type('sleep 60')
  await go('Containers')
  await expect(question).toContainText('everything that runs in it ends')
  await question.getByRole('button', { name: 'Stay' }).click()
  await expect(question).toHaveCount(0)
  await expect(page).toHaveURL(/\/terminal$/)

  await go('Containers')
  const other = page.waitForEvent('popup')
  await question.getByRole('link', { name: 'Open in new tab' }).click()
  await expect(await other).toHaveURL(/\/containers$/)
  await expect(question).toHaveCount(0)
  await expect(rows).toBeVisible()
  expect(closed).toBe(1)

  await page.evaluate(() => history.back())
  await expect(question).toBeVisible()
  await question.getByRole('button', { name: 'Leave' }).click()
  await expect(page).toHaveURL(/\/containers$/)
  await expect.poll(() => closed).toBe(2)

  await go('Terminal')
  await page.getByRole('button', { name: 'Open terminal' }).click()
  await expect(rows).toContainText('$')
  await page.keyboard.type('ls')
  // The browser asks by itself when its own tab closes.
  const asked = page.waitForEvent('dialog')
  const reload = page.reload().catch(() => {})
  const dialog = await asked
  expect(dialog.type()).toBe('beforeunload')
  await dialog.accept()
  await reload
})

test('signing out leaves a terminal without a question', async ({ page, podnest }) => {
  await page.route(/\/services\/[^/]+\/containers$/, (route) =>
    route.fulfill({ json: { items: [container('live', 1)], next: null } }),
  )
  await page.routeWebSocket(/\/terminal\?/, (socket) => socket.send(Buffer.from('$ ')))
  await openApp(page, podnest, 'terminal')
  await page.getByRole('button', { name: 'Open terminal' }).click()
  await expect(page.locator('.xterm-rows')).toContainText('$')
  await page.keyboard.type('ls')
  await page.getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(/\/sign-in/)
})

test('a server shows its containers and images', async ({ page, podnest }) => {
  await page.route(/\/servers\/[^/]+\/containers$/, (route) => {
    const items = [{ ...container('web-1', 1), service_name: 'Shop', compose_name: 'db' }]
    return route.fulfill({ json: { items, next: null } })
  })
  await page.route(/\/servers\/[^/]+\/images$/, (route) => {
    const image = {
      id: 'sha256:1',
      names: ['busybox'],
      size_bytes: 1,
      in_use: false,
      created_at: 1,
    }
    return route.fulfill({ json: { items: [image], next: null } })
  })
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers`)
  await page
    .getByRole('row', { name: /Podnest runs here/ })
    .getByRole('link')
    .click()
  await page
    .getByRole('navigation', { name: 'Parts of the server' })
    .getByRole('link', { name: 'Containers' })
    .click()
  await expect(page.getByRole('table', { name: 'Containers' })).toContainText('Shop')
  await expect(page.getByRole('table', { name: 'Containers' })).toContainText('db')
  await expect(page.getByRole('table', { name: 'Images' })).toContainText('Not in use')
})

test('the owner switches on the terminal of a server and opens it', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/servers`)
  await page
    .getByRole('row', { name: /Podnest runs here/ })
    .getByRole('link')
    .click()
  await page
    .getByRole('navigation', { name: 'Parts of the server' })
    .getByRole('link', { name: 'Terminal' })
    .click()
  const part = page.getByRole('region', { name: 'Terminal' })
  // Podnest's own server. The question says what is at stake there.
  await expect(part).toContainText('It is switched off.')
  await part.getByRole('button', { name: 'Switch on' }).click()
  const question = page.getByRole('dialog')
  await expect(question).toContainText('Podnest itself runs on this server.')
  await question.getByRole('button', { name: 'Cancel' }).click()

  const id = await page.evaluate(async () => {
    const answer = await fetch('/api/v1/servers', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name: 'Second', host: '192.0.2.1' }),
    })
    if (!answer.ok) throw new Error(await answer.text())
    return (await answer.json()).id
  })
  let old = true
  await page.routeWebSocket(/\/servers\/[^/]+\/terminal\?/, (socket) => {
    if (old) {
      socket.send(JSON.stringify({ error: 'Please sign in again.', code: 'sign_in_again' }))
      void socket.close()
      return
    }
    socket.send(Buffer.from('root@second:~# '))
  })
  await page.goto(`${podnest.url}/servers/${id}/terminal`)
  await expect(part).toContainText('It is switched off.')
  await part.getByRole('button', { name: 'Switch on' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch on' }).click()

  await part.getByRole('button', { name: 'Open terminal' }).click()
  const dialog = page.getByRole('dialog', { name: 'Show that it is you' })
  await expect(dialog).toContainText('this gives control of a whole server')
  old = false
  await dialog.getByLabel('Password').fill(owner.password)
  await dialog.getByRole('button', { name: 'Sign in' }).click()
  await expect(part.locator('.xterm-rows')).toContainText('root@second')

  await part.getByRole('button', { name: 'Close terminal' }).click()
  await part.getByRole('button', { name: 'Switch off' }).click()
  await expect(part).toContainText('It is switched off.')
})
