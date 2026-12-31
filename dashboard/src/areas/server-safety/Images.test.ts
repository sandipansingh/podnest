import { expect, test } from 'vitest'
import { sumUp } from './Images'

const app = {
  service_id: 'svc_1',
  name: 'Shop',
  known: true,
  critical: 0,
  high: 0,
  medium: 0,
  other: 0,
  fixable: 0,
  worst: [],
}

test('an image is called clean only if the scanner knows what is in it', () => {
  expect(sumUp(app)).toBe('No known holes.')
  expect(sumUp({ ...app, known: false })).toContain('cannot tell')
  expect(sumUp({ ...app, problem: 'It failed.' })).toBe('It failed.')
})

test('says how many holes a newer version closes', () => {
  const holes = { ...app, critical: 1, high: 2, other: 3 }
  expect(sumUp({ ...holes, fixable: 4 })).toBe(
    '1 critical, 2 high, 0 medium, 3 other. A newer version closes 4 of 6.',
  )
  expect(sumUp(holes)).toContain('No newer version')
})
