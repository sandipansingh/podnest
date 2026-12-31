import { expect, test } from 'vitest'
import { cleanUp } from './words'

test('the clean-up says only what it does', () => {
  expect(cleanUp({ versions: 1, networks: 0 })).toEqual([
    '1 earlier version is removed, because it holds env vars of the old team. Nobody can go back to it.',
  ])
  const [versions, networks] = cleanUp({ versions: 3, networks: 1 })
  expect(versions).toContain('3 earlier versions are removed')
  expect(networks).toContain('few seconds')
})
