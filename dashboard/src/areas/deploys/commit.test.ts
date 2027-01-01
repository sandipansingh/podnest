import { expect, test } from 'vitest'
import { FULL_ID, hasCommits } from './commit'

test('only code from Git has commits', () => {
  const of = (kind: 'git' | 'github' | 'image' | 'upload' | 'inline') =>
    hasCommits({ source: { kind, root_dir: '', watch_paths: [] } })
  expect([of('git'), of('github')]).toEqual([true, true])
  expect([of('image'), of('upload'), of('inline')]).toEqual([false, false, false])
  expect(hasCommits({ source: null })).toBe(false)
})

test('a commit needs its full ID', () => {
  // As a browser reads the pattern of a field.
  const fits = (text: string) => new RegExp(`^(?:${FULL_ID})$`, 'v').test(text)
  const sha = '95dcfa3633004da0049d3d0fa03f80589cbcaf31'
  expect([sha, ` ${sha}\n`, sha.toUpperCase(), 'a'.repeat(64)].every(fits)).toBe(true)
  expect(['', '95dcfa3', 'main', `${sha}0`, `${sha.slice(1)}g`].some(fits)).toBe(false)
})
