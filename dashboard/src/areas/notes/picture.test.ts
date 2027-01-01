import { expect, test } from 'vitest'
import { fitted, pictureProblem } from './picture'

test('a large picture gets smaller and keeps its shape', () => {
  expect(fitted(1024, 512)).toEqual({ width: 128, height: 64 })
  expect(fitted(300, 900)).toEqual({ width: 43, height: 128 })
})

test('a small one stays as it is, and a thin one never disappears', () => {
  expect(fitted(32, 16)).toEqual({ width: 32, height: 16 })
  expect(fitted(5000, 2)).toEqual({ width: 128, height: 1 })
})

test('only pictures of a sane size are read', () => {
  expect(pictureProblem({ type: 'image/png', size: 5_000 })).toBeUndefined()
  expect(pictureProblem({ type: 'image/jpeg', size: 5_000 })).toBeUndefined()
  expect(pictureProblem({ type: 'image/svg+xml', size: 500 })).toContain('PNG')
  expect(pictureProblem({ type: 'image/png', size: 11 * 1024 * 1024 })).toContain('10 MB')
})
