import { expect, test } from 'vitest'
import type { ImageUpdates } from '../../api/schema'
import { isSame, stateOf, timeZones } from './words'

const updates = (more: Partial<ImageUpdates> = {}): ImageUpdates => ({
  mode: 'tell',
  state: 'newest',
  image: 'ghost:6',
  looked_at: 1,
  failed: false,
  ...more,
})
const word = (more: Partial<ImageUpdates>) => stateOf(updates(more), 'app').word

test('a person reads in one word how old the image is', () => {
  expect(word({})).toBe('Up to date')
  expect(word({ mode: 'off' })).toBe('Not watched')
  expect(word({ state: 'nothing_newer' })).toBe('Nothing newer')
  expect(word({ state: 'newer' })).toBe('Newer version')
  expect(word({ state: 'newer', failed: true })).toBe('Update failed')
  expect(word({ state: 'unknown' })).toBe('Not known')
  expect(word({ state: 'unknown', looked_at: null })).toBe('Looking')
  // What was known before does not count while the registry does not answer.
  const lost = stateOf(updates({ state: 'newest', problem: 'No answer.' }), 'app')
  expect(lost).toEqual({ word: 'Could not look', look: 'failed', text: 'No answer.' })
  expect(stateOf(updates({ state: 'newer', newest: '2.1' }), 'service').text).toBe(
    'Version 2.1 is out.',
  )
})

test('only a real change can be saved', () => {
  const auto = updates({ mode: 'auto', hour: 3, time_zone: 'UTC' })
  expect(isSame(auto, { mode: 'auto', hour: 3, time_zone: 'UTC' })).toBe(true)
  expect(isSame(auto, { mode: 'auto', hour: 4, time_zone: 'UTC' })).toBe(false)
  expect(isSame(auto, { mode: 'tell' })).toBe(false)
  expect(isSame(updates(), { mode: 'tell', hour: 3 })).toBe(true)
})

test('a time zone that the browser does not know stays in the list', () => {
  const zones = timeZones('Asia/Kolkata', 'Old/Zone', null)
  expect(zones).toContain('UTC')
  expect(zones).toContain('Old/Zone')
  expect(zones.filter((zone) => zone === 'Asia/Kolkata')).toHaveLength(1)
  expect(timeZones()).toContain('Asia/Kolkata')
  expect(timeZones()).not.toContain('Asia/Calcutta')
})
