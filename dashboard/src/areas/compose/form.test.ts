import { expect, test } from 'vitest'
import type { Service } from '../../api/schema'
import { choicesOf, editOf, filesOf, linesOf, moveOf, pageRows, pagesOf } from './form'

const settings = {
  path: null,
  web: [{ service: 'web', port: 80, host: null, path: '/' }],
  open_ports: false,
  server_folders: ['/mnt/films:ro'],
  memory_mb: 1024,
  timeout_seconds: 300,
  stopped: false,
}

const service = {
  name: 'shop',
  source: { kind: 'inline' },
  settings,
} as unknown as Service

const form = {
  name: 'shop',
  server_folders: '/mnt/films:ro',
  memory_mb: '1024',
  timeout_seconds: '300',
}
const pages = [{ service: 'web', port: '80', host: '', path: '/' }]

test('empty rows are left out', () => {
  const empty = { service: '', port: '', host: '', path: '' }
  expect(pagesOf([empty, { ...empty, service: ' web ', port: '80' }])).toEqual([
    { service: 'web', port: 80, host: null, path: '/' },
  ])
  expect(filesOf([{ path: '', text: '' }])).toEqual({ files: {} })
  expect(linesOf(' /a \n\n/b:ro\n')).toEqual(['/a', '/b:ro'])
})

test('HTTPS inside is only named where it is on', () => {
  const row = { service: 'web', port: '8443', host: '', path: '/' }
  const safe = { service: 'web', port: 8443, host: null, path: '/', https: true }
  expect(pagesOf([{ ...row, https: true }])).toEqual([safe])
  expect(pagesOf([{ ...row, https: false }])[0]).not.toHaveProperty('https')
  expect(pagesOf(pageRows([safe]))).toEqual([safe])
})

test('the domain of a page is written like those under Domains', () => {
  const hostOf = (host: string) =>
    pagesOf([{ service: 'web', port: '80', host, path: '/' }])[0]!.host
  expect(hostOf(' API.shop.com ')).toBe('api.shop.com')
  expect(hostOf('https://Shop.com/')).toBe('shop.com')
  expect(hostOf('bücher.de')).toBe('xn--bcher-kva.de')
  // The server says what is wrong with it.
  expect(hostOf('shop')).toBe('shop')
})

test('a file keeps its spaces, and a path is given only once', () => {
  const text = '  a: 1\n'
  expect(filesOf([{ path: ' conf/a ', text }])).toEqual({ files: { 'conf/a': text } })
  const twice = [
    { path: 'a', text: '1' },
    { path: 'a', text: '2' },
  ]
  expect(filesOf(twice).problem).toBe('The file a is there twice.')
  expect(filesOf([{ path: '', text: 'secret' }]).problem).toBe('A file has no path.')
})

test('the choices of a new project', () => {
  expect(choicesOf({ ...form, open_ports: 'on' }, pages, ['con_1'])).toEqual({
    web: [{ service: 'web', port: 80, host: null, path: '/' }],
    registries: ['con_1'],
    open_ports: true,
    server_folders: ['/mnt/films:ro'],
    memory_mb: 1024,
    timeout_seconds: 300,
  })
})

test('only what changed is sent', () => {
  expect(editOf(service, form, pages, [])).toBeUndefined()
  expect(editOf(service, { ...form, name: 'Shop 2' }, pages, [])).toEqual({ name: 'Shop 2' })
  expect(editOf(service, { ...form, memory_mb: '512' }, [], [])).toEqual({
    memory_mb: 512,
    web: [],
  })
})

test('the place to build is sent only when another one is chosen', () => {
  expect(editOf(service, { ...form, build_on: 'server' }, pages, [])).toBeUndefined()
  expect(editOf(service, { ...form, build_on: 'build_server' }, pages, [])).toEqual({
    build_on: 'build_server',
  })
  const there = { ...service, settings: { ...settings, build_on: 'build_server' } } as never
  expect(editOf(there, form, pages, [])).toBeUndefined()
  expect(editOf(there, { ...form, build_on: 'server' }, pages, [])).toEqual({ build_on: 'server' })
})

test('registries are sent only when others are chosen', () => {
  const saved = {
    ...service,
    settings: { ...settings, registries: ['con_1'] },
  } as unknown as Service
  expect(editOf(saved, form, pages, ['con_1'])).toBeUndefined()
  expect(editOf(saved, form, pages, [])).toEqual({ registries: [] })
})

test('private base images are sent only when they changed', () => {
  const [a, b] = ['ghcr.io/acme/a', 'ghcr.io/acme/b'].map((image) => ({
    image,
    connection_id: 'con_1',
  }))
  const saved = {
    ...service,
    settings: { ...settings, base_images: [b, a] },
  } as unknown as Service
  // Without the fields, such as while the connections load, they stay.
  expect(editOf(saved, form, pages, [])).toBeUndefined()
  const written = { ...form, 'base_images:con_1': 'ghcr.io/acme/a\n\nghcr.io/acme/b' }
  expect(editOf(saved, written, pages, [])).toBeUndefined()
  expect(editOf(service, written, pages, [])).toEqual({ base_images: [a, b] })
  expect(editOf(saved, { ...form, 'base_images:con_1': '' }, pages, [])).toEqual({
    base_images: [],
  })
})

test('folders that the person may not see as a field stay as they are', () => {
  const { server_folders: _, ...rest } = form
  expect(editOf(service, rest, pages, [])).toBeUndefined()
})

test('the file and the files next to it are compared with what was shown', () => {
  const shown = { compose: 'services: {}\n', files: { a: '1' } }
  const same = { compose: 'services: {}\n', files: { a: '1' }, shown }
  expect(editOf(service, form, pages, [], same)).toBeUndefined()
  // A browser sends every line break of a text field as \r\n.
  expect(editOf(service, form, pages, [], { ...same, compose: 'services: {}\r\n' })).toBeUndefined()
  expect(editOf(service, form, pages, [], { ...same, compose: 'services: {a: {}}' })).toEqual({
    compose: 'services: {a: {}}',
  })
  expect(editOf(service, form, pages, [], { ...same, files: {} })).toEqual({ files: {} })
})

test('a file from Git has a place and a repository', () => {
  const git = {
    ...service,
    source: { kind: 'github', repo: 'acme/shop', branch: 'main', root_dir: '' },
  } as Service
  const code = { ...form, repo: 'acme/shop', branch: 'main', root_dir: '', path: '' }
  expect(editOf(git, code, pages, [])).toBeUndefined()
  expect(editOf(git, { ...code, path: 'deploy/compose.yml', branch: 'next' }, pages, [])).toEqual({
    path: 'deploy/compose.yml',
    source: { kind: 'github', repo: 'acme/shop', branch: 'next', root_dir: '' },
  })
})

test('what of the repository deploys it is sent when it changed, and kept otherwise', () => {
  const source = {
    kind: 'github',
    repo: 'acme/shop',
    branch: 'main',
    root_dir: '',
    watch_paths: ['shop/**'],
  }
  const git = { ...service, source } as Service
  const code = { ...form, repo: 'acme/shop', branch: 'main', root_dir: '', path: '' }
  const shown = { ...code, deploy_on: 'push', watch_paths: 'shop/**' }
  expect(editOf(git, shown, pages, [])).toBeUndefined()
  expect(editOf(git, { ...shown, branch: 'next' }, pages, [])?.source).toMatchObject({
    branch: 'next',
    watch_paths: ['shop/**'],
  })
  const changed = { ...shown, watch_paths: 'shop/**\r\n!shop/docs\r\n' }
  expect(editOf(git, changed, pages, [])?.source?.watch_paths).toEqual(['shop/**', '!shop/docs'])
  const tags = { ...code, deploy_on: 'tag', tag_pattern: 'v*' }
  expect(editOf(git, tags, pages, [])?.source?.tag_pattern).toBe('v*')
})

test('a pasted project moves to Git and back', () => {
  const source = { kind: 'github' as const, repo: 'acme/shop' }
  const code = { ...form, name: 'Shop 2', repo: 'acme/shop', path: 'deploy/compose.yml' }
  expect(moveOf(service, code, pages, [], { source })).toEqual({
    name: 'Shop 2',
    source,
    path: 'deploy/compose.yml',
  })
  const pasted = { compose: 'services: {}\r\n', files: { a: '1' } }
  expect(moveOf(service, form, pages, [], pasted)).toEqual({
    compose: 'services: {}\n',
    files: { a: '1' },
  })
})
