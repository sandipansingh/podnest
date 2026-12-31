import { expect, test } from 'vitest'
import { describeWatch, fixOf, stateOf, watchOf } from './words'

const app = { known: true, critical: 0, high: 0, medium: 0, other: 0, fixable: 0, problem: null }

test('an app is called clean only if somebody could look inside', () => {
  expect(stateOf(app)).toEqual({ look: 'live', word: 'None known' })
  expect(stateOf({ ...app, known: false }).word).toBe('Cannot tell')
  expect(stateOf({ ...app, problem: 'It failed.' }).word).toBe('Not checked')
})

test('the worst holes give the label', () => {
  expect(stateOf({ ...app, critical: 2, high: 9 })).toEqual({ look: 'failed', word: '2 critical' })
  expect(stateOf({ ...app, high: 9 })).toEqual({ look: 'building', word: '9 high' })
  expect(stateOf({ ...app, medium: 3, other: 1 })).toEqual({ look: 'asleep', word: '4 small' })
})

test('says how many a newer version closes', () => {
  expect(fixOf({ ...app, critical: 2, other: 3, fixable: 4 })).toBe('4 of 5')
  expect(fixOf({ ...app, critical: 2 })).toBe('None yet')
  expect(fixOf(app)).toBe('–')
})

test('the form and its line fit together', () => {
  const form = new FormData()
  form.set('tell_about', 'critical')
  form.set('hour', '3')
  form.set('time_zone', ' Asia/Kolkata ')
  const watch = watchOf(form)
  expect(watch).toEqual({ tell_about: 'critical', hour: 3, time_zone: 'Asia/Kolkata' })
  expect(describeWatch(watch)).toBe(
    'Every day at 03:00 (Asia/Kolkata). Teams hear about critical ones.',
  )
})
