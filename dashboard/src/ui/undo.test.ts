import { afterEach, expect, test } from 'vitest'
import { closeUndo, currentUndo, offerUndo } from './undo'

afterEach(closeUndo)

test('a change that was made can be undone', () => {
  offerUndo('My Shop was deleted.', { id: 'prj_1', audit_event_id: 'aud_1' })
  expect(currentUndo()).toEqual({ text: 'My Shop was deleted.', eventId: 'aud_1' })
})

test('only the newest change is offered', () => {
  offerUndo('One was deleted.', { audit_event_id: 'aud_1' })
  offerUndo('Two was deleted.', { audit_event_id: 'aud_2' })
  expect(currentUndo()?.eventId).toBe('aud_2')
})

test('a plan is not a change, so there is nothing to undo', () => {
  offerUndo('My Shop was deleted.', { plan_id: 'pln_1', change: {} })
  offerUndo('My Shop was deleted.', undefined)
  expect(currentUndo()).toBeUndefined()
})
