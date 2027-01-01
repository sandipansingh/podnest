// Installs one-click services through a running Podnest, and then does with each what people do:
// open its page, restart it, update it, go back after a broken update, delete it and take it out of
// the bin. Each step looks at the page and at a small file in every volume.
//
//   sudo ./start.sh /tmp/podnest-try ../../target/debug/podnest-server
//   sudo env "PATH=$PATH" node try.mjs /tmp/podnest-try ghost n8n
//
// For the update it puts an older version in the list first, see services.json. Only for a temporary
// machine: it writes into Podnest's database and removes the images it used.
import { execFile, execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { request } from 'node:https'
import { createRequire } from 'node:module'
import { arch } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { setTimeout as sleep } from 'node:timers/promises'
import { promisify } from 'node:util'

const own = import.meta.dirname
const { parseDocument } = createRequire(join(own, '../converter/package.json'))('yaml')
const run = promisify(execFile)
const API = 'http://127.0.0.1:3111/api/v1'
const [folder, ...names] = process.argv.slice(2)
const older = JSON.parse(readFileSync(join(own, 'services.json'), 'utf8'))
const results = join(folder, 'results')
mkdirSync(results, { recursive: true })

const docker = async (...args) => (await run('docker', args, { maxBuffer: 1 << 26 })).stdout.trim()

let cookie = ''
async function call(method, path, body) {
  const answer = await fetch(API + path, {
    method,
    headers: { cookie, ...(body && { 'content-type': 'application/json' }) },
    ...(body && { body: JSON.stringify(body) }),
  })
  const set = answer.headers.getSetCookie().map((one) => one.split(';')[0])
  if (set.length) cookie = set.join('; ')
  const text = await answer.text()
  if (!answer.ok) throw new Error(`${method} ${path}: ${answer.status} ${text}`)
  return text ? JSON.parse(text) : undefined
}

/** A request like that of a browser, through Caddy. */
const visit = (address) =>
  new Promise((done, failed) => {
    const url = new URL(address)
    const asked = request(
      {
        host: '127.0.0.1',
        port: 8443,
        servername: url.hostname,
        path: url.pathname + url.search,
        headers: { host: url.hostname, accept: 'text/html,*/*' },
        rejectUnauthorized: false,
        timeout: 15_000,
      },
      (answer) => {
        let text = ''
        answer.setEncoding('utf8').on('data', (part) => (text += part))
        answer.on('end', () => done({ status: answer.statusCode, to: answer.headers.location, text }))
      },
    )
    asked.on('timeout', () => asked.destroy(new Error('no answer in 15 seconds')))
    asked.on('error', failed).end()
  })

/** Follows redirects, and returns the last answer. */
async function open(address) {
  for (let step = 0; step < 8; step++) {
    const answer = await visit(address)
    if (!answer.to || answer.status < 300 || answer.status > 399) return { ...answer, address }
    address = new URL(answer.to, address).href
    if (!new URL(address).hostname.endsWith('.apps.test')) {
      throw new Error(`it sends visitors to ${address}`)
    }
  }
  throw new Error('it redirects for ever')
}

/** An address can take a moment after the service is ready. What took longer is written down. */
async function opens(address, seconds = 60) {
  const start = Date.now()
  for (;;) {
    let wrong
    try {
      const { status, text } = await open(address)
      // 401 is a page that asks for a password.
      if ((status < 400 && text.length > 0) || status === 401) {
        return Math.round((Date.now() - start) / 1000)
      }
      wrong = `${status} ${text.slice(0, 200)}`
    } catch (error) {
      wrong = error.message
    }
    if (Date.now() - start > seconds * 1000) throw new Error(`its page does not open: ${wrong}`)
    await sleep(1000)
  }
}

const db = new DatabaseSync(join(folder, 'data/podnest.db'))
db.exec('PRAGMA busy_timeout = 20000')
const row = (slug) => db.prepare('SELECT version, definition FROM templates WHERE slug = ?').get(slug)
const list = (slug, { version, definition }) =>
  db
    .prepare('UPDATE templates SET version = ?, definition = ? WHERE slug = ?')
    .run(version, definition, slug)

function changed(saved, version, change) {
  const definition = JSON.parse(saved.definition)
  definition.version = version
  definition.compose = change(definition.compose, definition)
  return { version, definition: JSON.stringify(definition) }
}

/** The version before. */
function before(slug, saved) {
  const images = Object.entries(older[slug] ?? {})
  if (!images.length) throw new Error('services.json names no older version')
  const version = images[0][1].split(':').at(-1)
  return changed(saved, version, (compose) => {
    for (const [now, then] of images) {
      if (!compose.includes(`image: ${now}\n`)) throw new Error(`there is no image ${now}`)
      compose = compose.replace(`image: ${now}\n`, `image: ${then}\n`)
    }
    return compose
  })
}

/** A version that spoils the data and stops. */
const broken = (saved) =>
  changed(saved, 'broken', (compose, { web }) => {
    const doc = parseDocument(compose)
    const { volumes = [] } = doc.toJS().services[web[0].service]
    const places = volumes
      .map((one) => (typeof one === 'string' ? one.split(':')[1] : one.target))
      .map((place) => `echo spoiled > '${place}/podnest-try'`)
    doc.setIn(['services', web[0].service, 'entrypoint'], ['sh', '-c', [...places, 'exit 1'].join('; ')])
    doc.setIn(['services', web[0].service, 'command'], [])
    return doc.toString()
  })

/** Waits until the newest deploy has ended and the service is at rest. */
async function atRest(id, seconds) {
  const start = Date.now()
  for (;;) {
    const [deploy] = (await call('GET', `/deploys?service_id=${id}&limit=1`)).items
    const service = await call('GET', `/services/${id}`)
    const over = ['ready', 'failed', 'canceled'].includes(deploy.state)
    const between = deploy.state === 'ready' && service.live_deploy_id !== deploy.id
    if (over && !between && !service.settings.update) return { deploy, service }
    if (Date.now() - start > seconds * 1000) {
      throw new Error(`it still is ${deploy.state} after ${seconds} seconds`)
    }
    await sleep(1000)
  }
}

const volumesOf = async (id) =>
  (await call('GET', `/services/${id}/volumes`)).items.filter(({ kind }) => kind === 'volume')

const inVolume = (volume, command) =>
  docker('run', '--rm', '-v', `${volume.id}:/v`, 'busybox:1.37', 'sh', '-c', command)

async function dataIsThere(volumes) {
  for (const volume of volumes) {
    const text = await inVolume(volume, 'cat /v/podnest-try').catch(() => 'nothing')
    if (text !== 'kept') throw new Error(`the volume ${volume.name} holds ${text}, not what was there`)
  }
}

let browser
/** What a person sees, also after its scripts ran. */
async function picture(slug, address) {
  let playwright
  try {
    playwright = createRequire(join(own, '../../tests/e2e/package.json'))('@playwright/test')
  } catch {
    return 'no browser'
  }
  const found = process.env.PODNEST_TRY_BROWSER
  browser ??= await playwright.chromium.launch({
    args: ['--host-resolver-rules=MAP *.apps.test 127.0.0.1:8443', '--no-sandbox'],
    // Not through the proxy of a cloud machine.
    proxy: { server: 'http://127.0.0.1:1', bypass: '*.apps.test' },
    ...(found && { executablePath: found }),
  })
  const page = await browser.newPage({ ignoreHTTPSErrors: true })
  try {
    await page.goto(address, { waitUntil: 'domcontentloaded', timeout: 60_000 })
    let words = ''
    for (let second = 0; second < 30 && words.length < 10; second++) {
      await sleep(1000)
      words = (await page.locator('body').innerText().catch(() => '')).trim()
      words ||= await page.locator('input').count().then((count) => (count ? 'has a form to fill' : ''))
    }
    await sleep(2000)
    await page.screenshot({ path: join(results, `${slug}-${arch()}.png`) })
    if (words.length < 10) throw new Error('its page stays empty in a browser')
    return { title: await page.title(), at: page.url() }
  } finally {
    await page.close()
  }
}

const containersOf = (id) =>
  docker('ps', '-a', '--format', '{{.Names}} {{.Status}}', '--filter', `name=${id}`)

/** Each container with its state and when it started. */
const startsOf = async (id) => {
  const names = await docker('ps', '-aq', '--filter', `name=${id}`)
  if (!names) return []
  const look = '{{.Name}} {{.State.Status}} {{.State.StartedAt}}'
  return (await docker('inspect', '--format', look, ...names.split('\n'))).split('\n')
}

async function until(seconds, wrong, ready) {
  const start = Date.now()
  while (!(await ready().catch(() => false))) {
    if (Date.now() - start > seconds * 1000) throw new Error(`${wrong} in ${seconds} seconds`)
    await sleep(1000)
  }
}

async function tryOne(slug, environment_id) {
  const done = { slug, arch: arch(), steps: {} }
  const newest = row(slug)
  let id
  let step = 'install'
  const start = { at: Date.now() }
  const passed = (more) => {
    done.steps[step] = { ok: true, seconds: Math.round((Date.now() - start.at) / 1000), ...more }
    console.log(`${slug}: ${step} ok`, JSON.stringify(done.steps[step]))
    start.at = Date.now()
  }
  try {
    if (!newest) throw new Error('Podnest does not offer it')
    done.version = newest.version
    const old = before(slug, newest)
    list(slug, old)
    const made = await call('POST', `/templates/${slug}/install`, { environment_id, name: slug })
    id = made.id
    const first = await atRest(id, 1200)
    if (first.deploy.state !== 'ready') throw new Error(first.deploy.reason)
    const { url } = first.service
    const volumes = await volumesOf(id)
    done.volumes = volumes.length
    passed({ version: first.service.version })

    step = 'open'
    const waited = await opens(url)
    const seen = await picture(slug, url)
    for (const volume of volumes) await inVolume(volume, 'echo kept > /v/podnest-try && chmod 666 /v/podnest-try')
    passed({ waited, seen })

    const looks = async (seconds) => {
      const waited = await opens(url, seconds)
      await dataIsThere(volumes)
      return waited
    }

    step = 'restart'
    const begun = await startsOf(id)
    await call('POST', `/services/${id}/restart`)
    await until(300, 'it did not restart', async () => {
      const now = await startsOf(id)
      // One that only prepares something may have ended long ago.
      return now.length > 0 && !now.some((one) => begun.includes(one) && one.includes(' running '))
    })
    passed({ waited: await looks(300) })

    step = 'update'
    list(slug, newest)
    await call('POST', `/services/${id}/update`)
    const second = await atRest(id, 1200)
    if (second.deploy.state !== 'ready') throw new Error(second.deploy.reason)
    if (second.service.version !== newest.version) throw new Error(`it has ${second.service.version}`)
    passed({ version: newest.version, waited: await looks(60) })

    step = 'go back'
    list(slug, broken(newest))
    await call('POST', `/services/${id}/update`)
    const third = await atRest(id, 1200)
    if (third.deploy.state !== 'failed') throw new Error(`a broken version is ${third.deploy.state}`)
    if (third.service.version !== newest.version) throw new Error(`it has ${third.service.version}`)
    passed({ waited: await looks(60), reason: third.deploy.reason.slice(0, 200) })
    list(slug, newest)

    step = 'delete'
    await call('DELETE', `/services/${id}`)
    for (let second = 0; (await containersOf(id)) !== ''; second++) {
      if (second > 120) throw new Error(`it still has ${await containersOf(id)}`)
      await sleep(1000)
    }
    const gone = await visit(url).then(({ status }) => status, () => 'no answer')
    if (gone < 400) throw new Error(`its page still answers with ${gone}`)
    passed({ page: gone })

    step = 'restore'
    await call('POST', `/bin/${id}/restore`)
    passed({ waited: await looks(600) })
    done.ok = true
  } catch (error) {
    done.steps[step] = { ok: false, seconds: Math.round((Date.now() - start.at) / 1000), why: error.message }
    done.ok = false
    console.log(`${slug}: ${step} FAILED ${error.message}`)
    if (id) {
      const all = (await containersOf(id)).split('\n').filter(Boolean)
      done.containers = all
      for (const name of all.map((line) => line.split(' ')[0])) {
        const { stdout, stderr } = await run('docker', ['logs', '--tail', '60', name], { maxBuffer: 1 << 26 })
        writeFileSync(join(results, `${name.replace(id, slug)}.log`), stdout + stderr)
      }
    }
  }
  writeFileSync(join(results, `${slug}-${arch()}.json`), `${JSON.stringify(done, null, 2)}\n`)
  if (newest) list(slug, newest)
  // Room for the next ones. What is in the bin has no containers, so its images can go.
  if (id && !process.env.PODNEST_TRY_KEEP) {
    await call('DELETE', `/services/${id}`).catch(() => {})
    for (let second = 0; second < 120 && (await containersOf(id)) !== ''; second++) await sleep(1000)
    for (const { id: volume } of await volumesOf(id).catch(() => [])) {
      await docker('volume', 'rm', volume).catch(() => {})
    }
    const images = await docker('images', '--format', '{{.Repository}}:{{.Tag}}', '--filter', `reference=podnest-app/${id}`)
    for (const image of images.split('\n').filter(Boolean)) await docker('rmi', '-f', image).catch(() => {})
  }
  return done
}

async function signIn() {
  const account = { email: 'ada@example.com', password: 'correct horse battery staple' }
  if (existsSync(join(folder, 'data/setup-token'))) {
    await call('POST', '/setup', { token: 'a-setup-token-for-tests', name: 'Ada', ...account })
  } else {
    await call('POST', '/sign-in', account)
  }
  const { teams } = await call('GET', '/me')
  const { id } = await call('POST', '/projects', { team_id: teams[0].id, name: 'Trials' })
  return (await call('GET', `/environments?project_id=${id}`)).items[0].id
}

execFileSync('docker', ['pull', '-q', 'busybox:1.37'])
const environment = await signIn()
for (let second = 0; !row('ghost'); second++) {
  if (second > 120) throw new Error('The list of one-click services stays empty.')
  await sleep(1000)
}
const wanted = names.length ? names : Object.keys(older)
const at_once = Number(process.env.PODNEST_TRY_AT_ONCE ?? 1)
const all = []
await Promise.all(
  Array.from({ length: at_once }, async () => {
    for (let slug = wanted.shift(); slug; slug = wanted.shift()) all.push(await tryOne(slug, environment))
  }),
)
await browser?.close()
const failed = all.filter(({ ok }) => !ok)
console.log(`${all.length - failed.length} of ${all.length} worked.`, failed.map(({ slug }) => slug).join(' '))
process.exitCode = failed.length ? 1 : 0
