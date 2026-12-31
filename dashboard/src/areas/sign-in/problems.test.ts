import { expect, test } from 'vitest'
import { problemIn } from './problems'

test('explains why the company login did not work', () => {
  expect(problemIn('?problem=expired')).toContain('took too long')
  expect(problemIn('?problem=other_teams')).toContain('other teams')
})

test('says something for a code it does not know, but never shows it', () => {
  expect(problemIn('?problem=Call+0900+123')).toBe('The company login did not work. Try again.')
  expect(problemIn('?problem=constructor')).toBe('The company login did not work. Try again.')
})

test('is quiet without a problem', () => {
  expect(problemIn('')).toBeUndefined()
  expect(problemIn('?next=/projects')).toBeUndefined()
})
