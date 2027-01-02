import { expect, test } from 'vitest'
import type { Service } from '../../api/schema'
import { editOf, settingsOf, textsOf } from './settings'

const app: Service = {
  id: 'svc_1',
  environment_id: 'env_1',
  project_id: 'prj_1',
  server_id: 'srv_local',
  kind: 'app',
  name: 'Web',
  slug: 'web',
  created_at: 0,
  source: {
    kind: 'github',
    repo: 'acme/web',
    branch: null,
    root_dir: '',
    connection_id: 'con_1',
    watch_paths: ['apps/**'],
  },
  settings: {
    build: { method: 'auto' },
    build_on: 'server',
    patch: null,
    start_command: null,
    before_live_command: null,
    before_live_minutes: null,
    port: null,
    health_path: '/',
    health_timeout_seconds: 60,
    memory_mb: 512,
    cpu_milli: null,
  },
}

const form = {
  name: 'Web',
  repo: 'acme/web',
  branch: '',
  root_dir: '',
  method: 'auto',
  build: '',
  patch: '',
  start_command: '',
  before_live_command: '',
  port: '',
  health_path: '/',
  health_timeout_seconds: '60',
  memory_mb: '512',
  cpu_milli: '',
}

test('nothing changed', () => {
  expect(editOf(app, form)).toBeUndefined()
})

test('the number of copies is sent only if a person changed it', () => {
  // The app was saved before copies existed.
  expect(editOf(app, { ...form, copies: '1' })).toBeUndefined()
  expect(editOf(app, { ...form, copies: '3' })).toEqual({ settings: { copies: 3 } })
  const three = { ...app, settings: { ...(app.settings as object), copies: 3 } }
  expect(editOf(three, { ...form, copies: '3' })).toBeUndefined()
  expect(editOf(three, { ...form, copies: '1' })).toEqual({ settings: { copies: 1 } })
  // A form without the field leaves it.
  expect(editOf(three, form)).toBeUndefined()
})

test('the highest number of copies can be set and taken away', () => {
  const up = (most_copies: string) => ({ ...form, copies: '1', most_copies })
  expect(editOf(app, up(''))).toBeUndefined()
  expect(editOf(app, up('4'))).toEqual({ settings: { most_copies: 4 } })
  const four = { ...app, settings: { ...(app.settings as object), most_copies: 4 } }
  expect(editOf(four, up('4'))).toBeUndefined()
  expect(editOf(four, up(''))).toEqual({ settings: { most_copies: null } })
  expect(editOf(four, form)).toBeUndefined()
})

test('only what changed is sent', () => {
  expect(editOf(app, { ...form, port: '3000', cpu_milli: '0.5' })).toEqual({
    settings: { port: 3000, cpu_milli: 500 },
  })
  expect(editOf(app, { ...form, save_database: 'on' })).toEqual({
    settings: { save_database: true },
  })
  const saving = (save_database: boolean) => ({
    ...app,
    settings: { ...(app.settings as object), save_database },
  })
  expect(editOf(saving(true), form)).toEqual({ settings: { save_database: null } })
  expect(editOf(saving(false), form)).toBeUndefined()
  expect(editOf(app, { ...form, https_inside: 'on' })).toEqual({ settings: { https_inside: true } })
  expect(editOf(app, { ...form, undo_on_errors: 'on' })).toEqual({
    settings: { undo_on_errors: true },
  })
  expect(editOf(app, { ...form, grpc: 'on' })).toEqual({ settings: { grpc: true } })
  const undoing = { ...app, settings: { ...(app.settings as object), undo_on_errors: true } }
  expect(editOf(undoing, { ...form, undo_on_errors: 'on' })).toBeUndefined()
  expect(editOf(undoing, form)).toEqual({ settings: { undo_on_errors: null } })
  expect(editOf(app, { ...form, start_arguments: 'tunnel run' })).toEqual({
    settings: { start_arguments: 'tunnel run' },
  })
  expect(editOf(app, { ...form, newest_build_only: 'on' })).toEqual({
    settings: { newest_build_only: true },
  })
  expect(editOf(app, { ...form, keep_git: 'on' })).toEqual({ settings: { keep_git: true } })
  expect(editOf(app, { ...form, stop_first: 'on' })).toEqual({ settings: { stop_first: true } })
  expect(editOf(app, { ...form, after_live_command: 'npm run warm' })).toEqual({
    settings: { after_live_command: 'npm run warm' },
  })
  expect(editOf(app, { ...form, before_live_minutes: '180' })).toEqual({
    settings: { before_live_minutes: 180 },
  })
  expect(editOf(app, { ...form, before_live_command: 'npm run migrate' })).toEqual({
    settings: { before_live_command: 'npm run migrate' },
  })
  expect(editOf(app, { ...form, name: 'Shop' })).toEqual({ name: 'Shop' })
})

test('the commands of a build can be changed and taken away', () => {
  const commands = { build_command: 'npm run site', output_dir: 'out' }
  expect(editOf(app, { ...form, ...commands })).toEqual({ settings: commands })
  const saved = { ...app, settings: { ...(app.settings as object), ...commands } }
  expect(editOf(saved, { ...form, ...commands })).toBeUndefined()
  // Another way to build does not show the fields.
  expect(editOf(saved, { ...form, method: 'heroku' })).toEqual({
    settings: { build: { method: 'heroku' }, build_command: null, output_dir: null },
  })
})

test('a folder of files can be a single-page app', () => {
  const files = { ...form, method: 'static', build: 'dist' }
  const build = { method: 'static', dir: 'dist' }
  expect(editOf(app, files)).toEqual({ settings: { build } })
  const single = { build: { ...build, single_page: true } }
  expect(editOf(app, { ...files, single_page: 'on' })).toEqual({ settings: single })
  const saved = { ...app, settings: { ...(app.settings as object), ...single } }
  expect(editOf(saved, { ...files, single_page: 'on' })).toBeUndefined()
  expect(editOf(saved, files)).toEqual({ settings: { build } })
})

test('a Dockerfile can have a stage', () => {
  const file = { ...form, method: 'dockerfile', build: 'Dockerfile' }
  const build = { method: 'dockerfile', path: 'Dockerfile' }
  expect(editOf(app, { ...file, stage: '' })).toEqual({ settings: { build } })
  const web = { ...build, stage: 'web' }
  expect(editOf(app, { ...file, stage: 'web' })).toEqual({ settings: { build: web } })
  const saved = { ...app, settings: { ...(app.settings as object), build: web } }
  expect(editOf(saved, { ...file, stage: 'web' })).toBeUndefined()
  expect(editOf(saved, { ...file, stage: '' })).toEqual({ settings: { build } })
})

test('GitHub can build it', () => {
  expect(editOf(app, { ...form, build_on: 'github' })).toEqual({ settings: { build_on: 'github' } })
})

test('a build server can build it', () => {
  const edit = editOf(app, { ...form, build_on: 'build_server' })
  expect(edit).toEqual({ settings: { build_on: 'build_server' } })
})

test('a patch keeps its spaces and lines, because they have a meaning', () => {
  const patchOf = (text: string) => {
    const data = new FormData()
    data.set('patch', text)
    return settingsOf(textsOf(data)).patch
  }
  const patch = '--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-a\n+b\n \n'
  expect(patchOf(patch)).toBe(patch)
  expect(patchOf(' \n')).toBeNull()
})

test('an empty field goes back to the default', () => {
  const saved = { ...app, settings: { ...(app.settings as object), port: 3000, cpu_milli: 500 } }
  expect(editOf(saved, form)).toEqual({ settings: { port: null, cpu_milli: null } })
})

test('the way to build has its own path', () => {
  expect(editOf(app, { ...form, method: 'dockerfile', build: 'a/Dockerfile' })).toEqual({
    settings: { build: { method: 'dockerfile', path: 'a/Dockerfile' } },
  })
  expect(editOf(app, { ...form, method: 'static', build: 'dist' })).toEqual({
    settings: { build: { method: 'static', dir: 'dist' } },
  })
  for (const method of ['railpack', 'nixpacks', 'heroku', 'paketo']) {
    expect(editOf(app, { ...form, method, build: 'left over' })).toEqual({
      settings: { build: { method } },
    })
  }
})

test('a changed source keeps what the form does not show', () => {
  expect(editOf(app, { ...form, branch: 'release' })).toEqual({
    source: { ...app.source, branch: 'release' },
  })
})

test('a connection is kept for another repo of the same host', () => {
  expect(editOf(app, { ...form, repo: 'other/web' })?.source?.connection_id).toBe('con_1')
  const source = { ...app.source, kind: 'git' as const, repo: 'https://git.example.com/a' }
  const elsewhere = (repo: string) => editOf({ ...app, source }, { ...form, repo })?.source
  expect(elsewhere('https://git.example.com/b')?.connection_id).toBe('con_1')
  expect(elsewhere('https://bad.example/a')?.connection_id).toBe(null)
  expect(elsewhere('https://git.example.com:81/a')?.connection_id).toBe(null)
  expect(elsewhere('https://x:y@bad.example/a')?.connection_id).toBe(null)
  expect(elsewhere('http://git.example.com/a')?.connection_id).toBe(null)
})

test('another repo of a connection is chosen by its name', () => {
  const source = { ...app.source, kind: 'git' as const, repo: 'acme/web' }
  expect(editOf({ ...app, source }, { ...form, repo: 'acme/api' })).toEqual({
    source: { ...source, repo: 'acme/api' },
  })
})

test('a connection is not kept for a repo of another host', () => {
  expect(editOf(app, { ...form, repo: 'https://gitlab.com/acme/web' })).toEqual({
    source: {
      ...app.source,
      kind: 'git',
      repo: 'https://gitlab.com/acme/web',
      connection_id: null,
    },
  })
})

test('private submodules are named for each connection, one on each line', () => {
  // Without the fields, such as while the connections load, what is saved stays.
  const submodules = [
    { repo: 'acme/a', connection_id: 'con_2' },
    { repo: 'acme/b', connection_id: 'con_3' },
  ]
  const saved = {
    ...app,
    settings: { ...(app.settings as object), submodules: [...submodules].reverse() },
  }
  expect(editOf(saved, form)).toBeUndefined()
  const written = { ...form, 'submodules:con_2': ' acme/a\n\n', 'submodules:con_3': 'acme/b' }
  expect(editOf(app, written)).toEqual({ settings: { submodules } })
  expect(editOf(saved, written)).toBeUndefined()
  expect(editOf(saved, { ...written, 'submodules:con_3': '' })).toEqual({
    settings: { submodules: [submodules[0]] },
  })
})

test('an image has no branch or folder', () => {
  const image = { ...app, source: { kind: 'image' as const, repo: 'nginx:1', root_dir: '' } }
  const { branch: _, root_dir: __, ...short } = form
  expect(editOf(image, { ...short, repo: 'nginx:1' })).toBeUndefined()
  expect(editOf(image, { ...short, repo: 'nginx:2' })).toEqual({
    source: { kind: 'image', repo: 'nginx:2', root_dir: '' },
  })
})

test('the folders that deploy are one on each line', () => {
  const git = { ...form, deploy_on: 'push' }
  expect(editOf(app, { ...git, watch_paths: 'apps/**' })).toBeUndefined()
  expect(editOf(app, { ...git, watch_paths: ' apps/web \r\n\n!apps/web/docs\n' })).toEqual({
    source: { ...app.source, tag_pattern: null, watch_paths: ['apps/web', '!apps/web/docs'] },
  })
  const { watch_paths: _, ...every } = app.source!
  expect(editOf({ ...app, source: every }, { ...git, watch_paths: '' })).toBeUndefined()
})

test('an app can be deployed only by hand, and keeps its rules for later', () => {
  const tags = { ...app, source: { ...app.source!, tag_pattern: 'v*' } }
  const hand = { ...form, deploy_on: 'hand' }
  expect(editOf(tags, hand)).toEqual({ settings: { deploy_by_hand: true } })
  const byHand = { ...tags, settings: { ...(app.settings as object), deploy_by_hand: true } }
  expect(editOf(byHand, hand)).toBeUndefined()
  expect(editOf(byHand, { ...form, deploy_on: 'tag', tag_pattern: 'v*' })).toEqual({
    settings: { deploy_by_hand: null },
  })
  expect(editOf(byHand, form)).toBeUndefined()
})

test('tags deploy instead of commits, and back', () => {
  const tags = { ...app.source!, tag_pattern: 'v*' }
  expect(editOf(app, { ...form, deploy_on: 'tag', tag_pattern: 'v*' })).toEqual({ source: tags })
  const back = { ...form, deploy_on: 'push', watch_paths: 'apps/**' }
  expect(editOf({ ...app, source: tags }, back)).toEqual({
    source: { ...tags, tag_pattern: null },
  })
})

test('an image is read with the chosen connection', () => {
  const image = {
    ...app,
    source: { kind: 'image' as const, repo: 'ghcr.io/acme/web', root_dir: '' },
  }
  const written = { ...form, repo: 'ghcr.io/acme/web' }
  expect(editOf(image, { ...written, connection_id: '' })).toBeUndefined()
  expect(editOf(image, { ...written, connection_id: 'con_2' })?.source).toMatchObject({
    ...image.source,
    connection_id: 'con_2',
  })
  const saved = { ...image, source: { ...image.source, connection_id: 'con_2' } }
  expect(editOf(saved, written)).toBeUndefined()
  expect(editOf(saved, { ...written, connection_id: '' })?.source?.connection_id).toBeNull()
})

test('private base images come from one field for each connection', () => {
  const written = {
    ...form,
    'base_images:con_2': 'ghcr.io/acme/b\n\n ghcr.io/acme/a ',
    'base_images:con_3': '',
  }
  const base_images = [
    { image: 'ghcr.io/acme/a', connection_id: 'con_2' },
    { image: 'ghcr.io/acme/b', connection_id: 'con_2' },
  ]
  expect(editOf(app, written)).toEqual({ settings: { base_images } })
  // The order says nothing.
  const saved = {
    ...app,
    settings: { ...(app.settings as object), base_images: [...base_images].reverse() },
  }
  expect(editOf(saved, written)).toBeUndefined()
  // Without the fields, the saved ones stay.
  expect(editOf(saved, form)).toBeUndefined()
  expect(editOf(saved, { ...form, 'base_images:con_2': '' })).toEqual({
    settings: { base_images: [] },
  })
})

test('who can open an app stays as it is without its field', () => {
  const saved = { ...app, settings: { ...(app.settings as object), reach: 'private' } }
  expect(editOf(saved, form)).toBeUndefined()
  expect(editOf(saved, { ...form, reach: 'public' })).toEqual({ settings: { reach: 'public' } })
  expect(editOf(saved, { ...form, reach: 'private' })).toBeUndefined()
})

test('an app that only has scheduled jobs', () => {
  const only = { reach: 'nobody', only_jobs: true }
  expect(editOf(app, { ...form, reach: 'jobs' })).toEqual({ settings: only })
  const saved = { ...app, settings: { ...(app.settings as object), ...only } }
  expect(editOf(saved, { ...form, reach: 'jobs' })).toBeUndefined()
  expect(editOf(saved, form)).toBeUndefined()
  expect(editOf(saved, { ...form, reach: 'nobody' })).toEqual({ settings: { only_jobs: null } })
})
