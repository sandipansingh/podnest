import { expect, test } from 'vitest'
import type { UpdateStatus } from '../../api/schema'
import { progressOf } from './update'

const update = (state: string, at = 5): UpdateStatus => ({ state, at, tried: '', message: '' })

test('an update goes on until the server says how it went', () => {
  expect(progressOf(undefined)).toBe('none')
  expect(progressOf(update('waiting'))).toBe('going')
  expect(progressOf(update('running'))).toBe('going')
  expect(progressOf(update('done'))).toBe('done')
  expect(progressOf(update('failed'))).toBe('failed')
})

test('the result of an older update is not taken for the one just asked for', () => {
  expect(progressOf(undefined, { last: 0 })).toBe('going')
  expect(progressOf(update('failed', 5), { last: 5 })).toBe('going')
  expect(progressOf(update('failed', 9), { last: 5 })).toBe('failed')
  expect(progressOf(undefined, { last: 0, late: true })).toBe('late')
  expect(progressOf(update('running', 9), { last: 5, late: true })).toBe('going')
})
