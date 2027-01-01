import { expect, test } from 'vitest'
import { connectedSource, gitSource, isOverSsh, sourceName } from './source'

test.each([
  ['acme/web', 'acme/web'],
  ['https://github.com/acme/web', 'acme/web'],
  ['https://github.com/acme/web.git', 'acme/web'],
  ['https://github.com/acme/web/', 'acme/web'],
  ['https://www.github.com/acme/web', 'acme/web'],
  ['github.com/acme/web', 'acme/web'],
  [' acme/web ', 'acme/web'],
])('%s is a GitHub repo', (text, repo) => {
  expect(gitSource(text)).toEqual({ kind: 'github', repo })
})

test('the address of a branch or folder on GitHub fills those in', () => {
  expect(gitSource('https://github.com/acme/web/tree/main/apps/shop')).toEqual({
    kind: 'github',
    repo: 'acme/web',
    branch: 'main',
    root_dir: 'apps/shop',
  })
  expect(gitSource('https://github.com/acme/web/tree/main')).toEqual({
    kind: 'github',
    repo: 'acme/web',
    branch: 'main',
  })
})

test.each([
  'https://gitlab.com/acme/web.git',
  'https://git.example.com/web',
  'git@gitlab.com:acme/web.git',
  // Whoever writes it like this wants a key for it. The public ones have an https address.
  'git@github.com:acme/web.git',
  'https://github.com.bad.example/acme/web',
  'http://user:pass@github.com/acme/web',
  'nonsense',
])('%s stays as it was written', (text) => {
  expect(gitSource(text)).toEqual({ kind: 'git', repo: text })
})

test('shows where the code comes from', () => {
  expect(sourceName({ kind: 'github', repo: 'acme/web' })).toBe('acme/web')
  expect(sourceName({ kind: 'image', repo: 'nginx:1.29' })).toBe('nginx:1.29')
  expect(sourceName({ kind: 'upload' })).toBe('Uploaded from a computer')
  expect(sourceName({ kind: 'inline' })).toBe('A pasted Dockerfile')
  expect(sourceName(null)).toBe('No code yet')
})

test('a repo of a connection is saved by its name', () => {
  const gitlab = { id: 'con_1', provider: 'gitlab' }
  const github = { id: 'con_2', provider: 'github' }
  expect(connectedSource(' group/sub/web ', gitlab)).toEqual({
    kind: 'git',
    repo: 'group/sub/web',
    connection_id: 'con_1',
  })
  expect(connectedSource('https://github.com/acme/web', github)).toEqual({
    kind: 'github',
    repo: 'acme/web',
    connection_id: 'con_2',
  })
})

test.each(['git@git.example:acme/web.git', 'ssh://git@git.example:2222/acme/web', 'me@host:web'])(
  '%s needs a deploy key',
  (repo) => {
    expect(isOverSsh(gitSource(repo))).toBe(true)
  },
)

test('other sources need no deploy key', () => {
  for (const repo of ['https://git.example/a@b.git', 'acme/web', 'nonsense', '']) {
    expect(isOverSsh(gitSource(repo))).toBe(false)
  }
  expect(isOverSsh({ kind: 'git', repo: 'a@b:c', connection_id: 'con_1' })).toBe(false)
  expect(isOverSsh({ kind: 'image', repo: 'a@sha256:1' })).toBe(false)
  expect(isOverSsh(null)).toBe(false)
})
