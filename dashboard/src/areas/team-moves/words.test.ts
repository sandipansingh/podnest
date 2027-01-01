import { expect, test } from 'vitest'
import { cleanUp, withLinks } from './words'

test('the clean-up says only what it does', () => {
  expect(cleanUp({ versions: 1, networks: 0 })).toEqual([
    '1 earlier version is removed, because it holds env vars of the old team. Nobody can go back to it.',
  ])
  const [versions, networks] = cleanUp({ versions: 3, networks: 1 })
  expect(versions).toContain('3 earlier versions are removed')
  expect(networks).toContain('few seconds')
})

test('names of the project lead to their pages, all others stay text', () => {
  const services = [
    { id: 'app', kind: 'app', name: 'web' },
    { id: 'db', kind: 'database', name: 'data' },
    { id: 'one', kind: 'app', name: 'twice' },
    { id: 'two', kind: 'app', name: 'twice' },
  ]
  const parts = (text: string) => withLinks(text, 'shop', services)
  expect(parts('"web" is on the server "box". Move it.')).toEqual([
    { text: '"' },
    { text: 'web', to: '/projects/shop/apps/app/settings' },
    { text: '" is on the server "box". Move it.' },
  ])
  expect(parts('Wait for "data".')[1]).toEqual({ text: 'data', to: '/databases/db/settings' })
  // Which of two is meant, or one in the bin, nobody can tell by the name.
  for (const text of ['"twice" is busy.', '"web" (in the bin) is busy.', 'Nothing here.']) {
    expect(parts(text)).toEqual([{ text }])
  }
})
