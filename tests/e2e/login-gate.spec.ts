import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer, type Server } from 'node:http'
import { request } from 'node:https'
import type { AddressInfo } from 'node:net'
import { networkInterfaces, tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { DatabaseSync } from 'node:sqlite'
import { fileURLToPath } from 'node:url'
import { chromium, test, type Browser, type Page } from '@playwright/test'
import { expect, owner, setUp } from './podnest.ts'

// The login gate from the outside: an app deployed from Git by the real programs, behind the real
// Caddy, opened by people with a real browser. It takes the names of a real install in Docker.

const program = fileURLToPath(new URL('../../target/debug/podnest-server', import.meta.url))
const install = fileURLToPath(new URL('../../install/server/', import.meta.url))
const PYTHON = 'python:3.14-alpine'
const DASHBOARD = 'https://podnest.test'
const APP = 'https://shop.apps.test'
const OWN_DOMAIN = 'https://shop.test'
const REDIRECT = 'https://www.shop.test'

/** Shows the path and the cookies it got, tries to set one of Podnest's, and has a WebSocket. */
const CODE = `
import base64, hashlib, html, os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class App(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        if self.headers.get("Upgrade"):
            key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            self.send_response(101)
            self.send_header("Connection", "Upgrade")
            self.send_header("Upgrade", "websocket")
            accept = base64.b64encode(hashlib.sha1(key.encode()).digest()).decode()
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.wfile.write(bytes([0x81, 5]) + b"hello")
            self.connection.recv(1024)
            self.close_connection = True
            return
        got = html.escape(self.path + " cookies=" + (self.headers.get("Cookie") or "none"))
        text = ("<h1>VERSION</h1><p>" + got + "</p>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(text)))
        self.send_header("Set-Cookie", "mine=1; Path=/")
        self.send_header("Set-Cookie", "__Host-podnest_gate=evil; Path=/; Secure")
        self.end_headers()
        self.wfile.write(text)
ThreadingHTTPServer(("0.0.0.0", int(os.environ["PORT"])), App).serve_forever()
`

/** Takes the place of the container podnest-web, because web runs outside of Docker here. */
const WEB = `
import socket, sys, threading
def copy(a, b):
    try:
        while data := a.recv(65536): b.sendall(data)
        b.shutdown(socket.SHUT_WR)
    except OSError: pass
server = socket.create_server(("0.0.0.0", 3000))
while True:
    a, _ = server.accept()
    b = socket.create_connection(("host.docker.internal", int(sys.argv[1])))
    for pair in ((a, b), (b, a)): threading.Thread(target=copy, args=pair, daemon=True).start()
`

const run = (command: string, args: string[], cwd?: string) =>
  execFileSync(command, args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim()
const docker = (...args: string[]) => run('docker', args)
const quiet = (...args: string[]) => {
  try {
    return docker(...args)
  } catch {
    return ''
  }
}

class Install {
  folder = ''
  programs: ChildProcess[] = []
  git: Server | undefined
  repo = ''
  port = 0
  browser!: Browser
  log: string[] = []
  pages: Page[] = []

  async start() {
    if (quiet('container', 'inspect', 'podnest-caddy')) throw new Error('Podnest runs here already')
    this.folder = await mkdtemp(join(tmpdir(), 'podnest-gate-'))
    for (const name of ['data', 'run/caddy', 'caddy/data', 'caddy/config', 'code/shop'])
      await mkdir(join(this.folder, name), { recursive: true })
    await writeFile(join(this.folder, 'data/setup-token'), 'a-setup-token-for-tests')
    run('git', ['init', '-q', '-b', 'main'], join(this.folder, 'code/shop'))
    await this.serveGit()

    const versions = await readFile(join(install, 'versions.env'), 'utf8')
    const image = /^CADDY_IMAGE=(.+)$/m.exec(versions)?.[1] ?? ''
    const config = (await readFile(join(install, 'caddy.json'), 'utf8'))
      .replace('@DASHBOARD_DOMAIN@', 'podnest.test')
      .replace('@ISSUERS@', '{ "module": "internal" }')
    await writeFile(join(this.folder, 'caddy.json'), config)
    quiet('network', 'create', 'podnest')
    const mount = (from: string, to: string) => ['-v', `${join(this.folder, from)}:${to}`]
    docker(
      ...['run', '-d', '--name', 'podnest-caddy', '--network', 'podnest'],
      ...['--user', `${process.getuid?.()}:${process.getgid?.()}`, '-p', '127.0.0.1::443'],
      ...mount('caddy.json', '/etc/caddy/caddy.json:ro'),
      ...mount('caddy/data', '/data'),
      ...mount('caddy/config', '/config'),
      ...mount('run/caddy', '/run/caddy'),
      ...[image, 'caddy', 'run', '--config', '/etc/caddy/caddy.json', '--resume'],
    )
    const web = await this.run('web')
    void this.run('engine')
    docker(
      ...['run', '-d', '--name', 'podnest-web', '--network', 'podnest'],
      ...['--add-host', 'host.docker.internal:host-gateway', PYTHON, 'python', '-c', WEB, web],
    )
    this.port = Number(docker('port', 'podnest-caddy', '443/tcp').split('\n')[0]?.split(':').pop())
    this.browser = await chromium.launch({
      // Whatever proxy this machine uses, the names of this test are here.
      proxy: { server: 'http://127.0.0.1:9', bypass: '*.test' },
      args: [`--host-resolver-rules=MAP *.test 127.0.0.1:${this.port}`],
    })
  }

  /** Starts one of the two programs. For `web`, returns its port. */
  run(mode: 'web' | 'engine') {
    const at = (name: string) => join(this.folder, name)
    const child = spawn(program, [mode], {
      env: {
        PATH: process.env.PATH,
        HOME: process.env.HOME,
        // On a machine whose network has its own certificate, builds must trust it.
        ...(process.env.SSL_CERT_FILE && { SSL_CERT_FILE: process.env.SSL_CERT_FILE }),
        PODNEST_DATA_DIR: at('data'),
        PODNEST_WEB_ADDR: '0.0.0.0:0',
        PODNEST_ENGINE_SOCKET: at('run/engine.sock'),
        PODNEST_CADDY_SOCKET: at('run/caddy/admin.sock'),
        PODNEST_DASHBOARD_DOMAIN: 'podnest.test',
        PODNEST_APPS_DOMAIN: 'apps.test',
        PODNEST_TLS: 'internal',
      },
      stdio: ['ignore', 'ignore', 'pipe'],
    })
    this.programs.push(child)
    return new Promise<string>((found, failed) => {
      child.on('error', failed)
      createInterface(child.stderr).on('line', (line) => {
        this.log.push(`${mode}: ${line}`)
        const port = /listens on .*:(\d+)/.exec(line)?.[1]
        if (port) found(port)
      })
    })
  }

  /** Serves the code over HTTP, with the program that Git ships for this. */
  async serveGit() {
    const root = join(this.folder, 'code')
    const server = createServer((request, response) => {
      const url = new URL(request.url ?? '/', 'http://git')
      const backend = spawn('git', ['http-backend'], {
        env: {
          PATH: process.env.PATH,
          GIT_PROJECT_ROOT: root,
          GIT_HTTP_EXPORT_ALL: '1',
          REQUEST_METHOD: request.method,
          PATH_INFO: url.pathname,
          QUERY_STRING: url.search.slice(1),
          CONTENT_TYPE: request.headers['content-type'] ?? '',
          HTTP_CONTENT_ENCODING: request.headers['content-encoding'] ?? '',
          GIT_PROTOCOL: String(request.headers['git-protocol'] ?? ''),
        },
        stdio: ['pipe', 'pipe', 'ignore'],
      })
      request.pipe(backend.stdin)
      const parts: Buffer[] = []
      backend.stdout.on('data', (part: Buffer) => parts.push(part))
      backend.on('close', () => {
        const all = Buffer.concat(parts)
        const end = all.indexOf('\r\n\r\n')
        for (const line of all.subarray(0, end).toString().split('\r\n')) {
          const [name = '', value = ''] = line.split(': ')
          if (name === 'Status') response.statusCode = Number.parseInt(value)
          else response.setHeader(name, value)
        }
        response.end(all.subarray(end + 4))
      })
    })
    // Podnest never fetches code from the machine's local address, so this uses its own in the network.
    const own = Object.values(networkInterfaces()).flat()
    const address = own.find((one) => one?.family === 'IPv4' && !one.internal)?.address
    if (!address) throw new Error('this machine has no network address')
    await new Promise<void>((done) => server.listen(0, address, done))
    this.git = server
    this.repo = `http://${address}:${(server.address() as AddressInfo).port}/shop/.git`
  }

  async push(version: string) {
    const folder = join(this.folder, 'code/shop')
    const file = `FROM ${PYTHON}\nCOPY app.py /app.py\nCMD ["python", "/app.py"]\n`
    await writeFile(join(folder, 'Dockerfile'), file)
    await writeFile(join(folder, 'app.py'), CODE.replace('VERSION', version))
    const who = [
      '-c',
      'user.name=t',
      '-c',
      'user.email=t@example.com',
      '-c',
      'commit.gpgsign=false',
    ]
    run('git', ['add', '-A'], folder)
    run('git', [...who, 'commit', '-q', '-m', version], folder)
  }

  /**
   * What has no route yet is written into the database: a member and a stranger with the owner's
   * password, an own domain, and one that leads to it.
   */
  prepare(serviceId: string, teamId: string) {
    const db = new DatabaseSync(join(this.folder, 'data/podnest.db'), { timeout: 5000 })
    const person = db.prepare(
      'INSERT INTO users (id, email, name, password_hash) SELECT ?, ?, ?, password_hash FROM users WHERE email = ?',
    )
    person.run('usr_member', 'member@example.com', 'Member', owner.email)
    person.run('usr_stranger', 'stranger@example.com', 'Stranger', owner.email)
    db.prepare('INSERT INTO members (id, team_id, user_id, role_id) VALUES (?, ?, ?, ?)').run(
      ...['mbr_member', teamId, 'usr_member', 'role_member'],
    )
    const domain = db.prepare(
      "INSERT INTO domains (id, service_id, host, path, redirect_to, headers, access_rules, status) VALUES (?, ?, ?, '/', ?, '{}', '{}', 'active')",
    )
    domain.run('dom_1', serviceId, 'shop.test', null)
    domain.run('dom_2', serviceId, 'www.shop.test', 'shop.test')
    db.close()
  }

  async person() {
    const context = await this.browser.newContext({ ignoreHTTPSErrors: true })
    const page = await context.newPage()
    this.pages.push(page)
    page.on('requestfailed', (lost) =>
      this.log.push(`browser: ${lost.method()} ${lost.url()} ${lost.failure()?.errorText}`),
    )
    return page
  }

  async stop() {
    await this.browser?.close()
    for (const child of this.programs) {
      const gone = new Promise((done) => child.on('exit', done))
      if (child.exitCode === null && child.kill()) await gone
    }
    this.git?.close()
    quiet('rm', '-f', '-v', 'podnest-caddy', 'podnest-web', 'podnest-buildkit')
    const all = (...args: string[]) =>
      quiet(...args)
        .split(/\s+/)
        .filter(Boolean)
    // Only its own: other tests may use the same Docker.
    for (const { id } of this.rows('environments')) {
      const label = `label=dev.podnest.environment=${id}`
      for (const one of all('ps', '-aq', '--filter', label)) quiet('rm', '-f', '-v', one)
      for (const one of all('network', 'ls', '-q', '--filter', label)) quiet('network', 'rm', one)
    }
    for (const { id } of this.rows('services'))
      for (const one of all('images', '-q', '--filter', `reference=podnest-app/${id}`))
        quiet('rmi', '-f', one)
    if (this.folder) await rm(this.folder, { recursive: true, force: true })
  }

  /** Nothing if it did not get as far as its database. */
  private rows(table: 'environments' | 'services') {
    const file = this.folder && join(this.folder, 'data/podnest.db')
    if (!file || !existsSync(file)) return []
    const db = new DatabaseSync(file, { timeout: 5000 })
    try {
      return db.prepare(`SELECT id FROM ${table}`).all() as { id: string }[]
    } finally {
      db.close()
    }
  }
}

/** Calls the API as the person who is signed in on this page. The page must show the dashboard. */
async function call(page: Page, method: string, path: string, data?: unknown) {
  // Chromium ends its requests when a Docker network comes or goes. Reading again changes nothing.
  const again = method === 'GET' ? 5 : 0
  const [status, text] = await page.evaluate(
    async ([method, path, body, again]) => {
      const headers = { 'Content-Type': 'application/json' }
      for (let tries = 0; ; tries++) {
        try {
          const answer = await fetch(`/api/v1${path}`, { method, headers, body })
          return [answer.status, await answer.text()] as const
        } catch (error) {
          if (tries >= again) throw error
          await new Promise((done) => setTimeout(done, 200))
        }
      }
    },
    [method, path, data === undefined ? undefined : JSON.stringify(data), again] as const,
  )
  expect(status, `${method} ${path}: ${text}`).toBeLessThan(300)
  return text ? JSON.parse(text) : null
}

/**
 * Chromium ends all requests when an address of the machine changes. A new container brings one, and
 * with IPv6 it changes again about 2 seconds later, once the machine knows that nobody else has it.
 */
async function quietNetwork() {
  const addresses = () => readFile('/proc/net/if_inet6', 'utf8').catch(() => '')
  let before = await addresses()
  await expect(async () => {
    await new Promise((done) => setTimeout(done, 2_500))
    const now = await addresses()
    const same = now === before
    before = now
    expect(same).toBe(true)
  }).toPass({ timeout: 30_000 })
}

async function deploy(page: Page, app: string) {
  const made = await call(page, 'POST', `/services/${app}/deploys`, {})
  for (;;) {
    const now = await call(page, 'GET', `/deploys/${made.id}`)
    if (now.state === 'ready' && now.live) return now
    expect(now.state, JSON.stringify(now)).not.toMatch(/failed|canceled/)
    await page.waitForTimeout(200)
  }
}

/** Opens an address as someone without any cookies, and follows it nowhere. */
function open(url: string, method = 'GET') {
  const [, hostname = '', path] = /^https:\/\/([^/]+)(.*)$/.exec(url) ?? []
  return new Promise<{ status: number; text: string }>((done, failed) => {
    const asked = request(
      {
        host: '127.0.0.1',
        port: podnest.port,
        servername: hostname,
        method,
        path: path || '/',
        headers: { Host: hostname, Accept: 'text/html' },
        rejectUnauthorized: false,
        agent: false,
        timeout: 30_000,
      },
      (answer) => {
        let text = ''
        answer.on('data', (part) => (text += part))
        answer.on('end', () => done({ status: answer.statusCode ?? 0, text }))
        answer.on('error', failed)
      },
    )
    asked.on('timeout', () => asked.destroy(new Error(`${url} did not answer`)))
    asked.on('error', failed)
    asked.end()
  })
}

/**
 * The status right after the gate was switched. Caddy then replaces its whole config, which can drop
 * a request that arrives in the same millisecond. Whoever gets nothing asks again.
 */
async function statusNow(url: string) {
  const answer = await open(url).catch(() => null)
  return answer?.status ?? 'no answer'
}

const podnest = new Install()
test.setTimeout(240_000)
test.afterAll(() => podnest.stop())

// Its containers come and go, which would end requests of tests that run beside it. So it runs alone.
test(
  'the login gate lets members into a deployed app and nobody else',
  { tag: '@alone' },
  async () => {
    try {
      await podnest.start()
      await theWholeStory()
    } catch (error) {
      const known = (line: string) => line.includes('is not offered')
      console.log(
        podnest.log
          .filter((line) => !known(line))
          .slice(-40)
          .join('\n'),
      )
      for (const page of podnest.pages)
        console.log(page.url(), await page.locator('body').innerText().catch(String))
      throw error
    }
  },
)

async function theWholeStory() {
  const admin = await podnest.person()
  await expect(async () => {
    expect((await open(`${DASHBOARD}/api/v1/system/health`)).status).toBe(200)
  }).toPass({ timeout: 30_000 })
  await quietNetwork()
  await setUp(admin, { url: DASHBOARD, token: 'a-setup-token-for-tests' })
  const team = (await call(admin, 'GET', '/me')).teams[0].id
  const project = await call(admin, 'POST', '/projects', { team_id: team, name: 'Shop' })
  const environments = await call(admin, 'GET', `/environments?project_id=${project.id}`)
  const { id: app } = await call(admin, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'Shop',
    source: { kind: 'git', repo: podnest.repo },
  })
  await podnest.push('one')
  const first = await deploy(admin, app)

  // Without a gate, everybody sees the app.
  const visitor = await podnest.person()
  await expect(async () => {
    await visitor.goto(APP)
    await expect(visitor.getByRole('heading', { name: 'one' })).toBeVisible({ timeout: 500 })
  }).toPass({ timeout: 10_000 })
  podnest.prepare(app, team)

  // The app's container changed the addresses of the machine.
  await quietNetwork()

  // The gate closes every address, at once.
  await call(admin, 'PUT', `/services/${app}/login-gate`, { on: true })
  const start = Date.now()
  await expect.poll(() => statusNow(APP), { intervals: [50], timeout: 5_000 }).toBe(302)
  console.log(`closed after ${Date.now() - start} ms`)
  // The two new domains get their certificates in the background.
  for (const host of [OWN_DOMAIN, REDIRECT]) {
    const ready = async () => expect((await open(host)).status).toBe(302)
    await expect(ready).toPass({ timeout: 15_000 })
  }
  const closed = async () => {
    for (const host of [APP, OWN_DOMAIN, REDIRECT]) {
      for (const path of ['/', '/app.js', '/.podnest/gate/x', '/%2e%2e/secret']) {
        const answer = await open(host + path)
        expect(answer.status, host + path).toBe(302)
        expect(answer.text).not.toContain('<h1>')
      }
      expect((await open(host, 'POST')).status, `POST ${host}`).toBe(401)
    }
  }
  await closed()
  // The address of a single version is no way around the gate.
  expect(first.url).toMatch(/^https:\/\/shop-[^.]+\.apps\.test$/)
  const ofDeploy = await open(first.url)
  expect(ofDeploy.status).toBe(302)
  expect(ofDeploy.text).not.toContain('<h1>')

  // A member signs in on the way, and comes out where they wanted to go.
  const member = await podnest.person()
  await member.goto(`${APP}/cart?item=1&size=%C3%A9`)
  await expect(member).toHaveURL(/^https:\/\/podnest\.test\/sign-in\?next=/)
  await member.getByLabel('Email').fill('member@example.com')
  await member.getByLabel('Password').fill(owner.password)
  await member.getByRole('button', { name: 'Sign in' }).click()
  await expect(member).toHaveURL(`${APP}/cart?item=1&size=%C3%A9`)
  await expect(member.getByRole('heading', { name: 'one' })).toBeVisible()
  await member.reload()
  await expect(member.getByText('/cart?item=1&size=%C3%A9 cookies=mine=1')).toBeVisible()
  const said = await member.evaluate(
    () =>
      new Promise((done) => {
        const socket = new WebSocket(`wss://${location.host}/live`)
        socket.onmessage = (event) => done(event.data)
        socket.onerror = () => done('refused')
      }),
  )
  expect(said).toBe('hello')
  // They are signed in now, so the other addresses open without a question.
  await member.goto(`${OWN_DOMAIN}/about`)
  await expect(member).toHaveURL(`${OWN_DOMAIN}/about`)
  await expect(member.getByRole('heading', { name: 'one' })).toBeVisible()
  await member.goto(`${REDIRECT}/help`)
  await expect(member).toHaveURL(`${OWN_DOMAIN}/help`)

  // Someone with an account but without access to the project stays out.
  const stranger = await podnest.person()
  await stranger.goto(APP)
  await stranger.getByLabel('Email').fill('stranger@example.com')
  await stranger.getByLabel('Password').fill(owner.password)
  await stranger.getByRole('button', { name: 'Sign in' }).click()
  await expect(stranger.getByRole('heading', { name: 'No access' })).toBeVisible()
  await stranger.goto(OWN_DOMAIN)
  await expect(stranger.getByRole('heading', { name: 'No access' })).toBeVisible()

  // A new version changes nothing about it, not for a moment.
  await podnest.push('two')
  let going = true
  const seen = new Set<number>()
  const watching = (async () => {
    while (going) seen.add((await open(APP)).status)
  })()
  await deploy(admin, app)
  await member.goto(APP)
  await expect(async () => {
    await member.reload()
    await expect(member.getByRole('heading', { name: 'two' })).toBeVisible({ timeout: 500 })
  }).toPass({ timeout: 10_000 })
  going = false
  await watching
  expect([...seen]).toEqual([302])

  // The new version brought a container, so the addresses of the machine changed again.
  await quietNetwork()

  // Signing out of Podnest closes the app too.
  await member.goto(DASHBOARD)
  await call(member, 'POST', '/sign-out')
  await member.goto(APP)
  await expect(member).toHaveURL(/^https:\/\/podnest\.test\/sign-in/)

  // Without web nobody gets in, and signing in works again when it is back.
  docker('pause', 'podnest-web')
  expect((await open(APP)).status).toBeGreaterThanOrEqual(500)
  docker('unpause', 'podnest-web')
  await closed()

  // Off again: everybody sees it, at every address.
  await call(admin, 'PUT', `/services/${app}/login-gate`, { on: false })
  await expect.poll(() => statusNow(APP), { intervals: [50], timeout: 5_000 }).toBe(200)
  await visitor.goto(`${REDIRECT}/help`)
  await expect(visitor).toHaveURL(`${OWN_DOMAIN}/help`)
  await expect(visitor.getByRole('heading', { name: 'two' })).toBeVisible()
}
