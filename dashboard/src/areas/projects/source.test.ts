import { expect, test } from 'vitest'
import { connectedSource, gitSource, sourceName } from './source'

test.each([
  ['acme/web', 'acme/web'],
  ['https://github.com/acme/web', 'acme/web'],
  ['https://github.com/acme/web.git', 'acme/web'],
  ['https://github.com/acme/web/', 'acme/web'],
  ['https://www.github.com/acme/web', 'acme/web'],
  ['github.com/acme/web', 'acme/web'],
  ['git@github.com:acme/web.git', 'acme/web'],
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
  expect(sourceName(null)).toBe('No code yet')
})

test('a repo of a connection is found by its name', () => {
  const repos = [{ name: 'acme/web', url: 'https://gitlab.com/acme/web.git', private: true }]
  expect(connectedSource('acme/web', { id: 'con_1', provider: 'gitlab' }, repos)).toEqual({
    kind: 'git',
    repo: 'https://gitlab.com/acme/web.git',
    connection_id: 'con_1',
  })
  expect(connectedSource('acme/web', { id: 'con_2', provider: 'github' }, repos)).toEqual({
    kind: 'github',
    repo: 'acme/web',
    connection_id: 'con_2',
  })
  expect(
    connectedSource('https://a.example/b', { id: 'con_1', provider: 'gitlab' }, repos),
  ).toEqual({ kind: 'git', repo: 'https://a.example/b', connection_id: 'con_1' })
})
