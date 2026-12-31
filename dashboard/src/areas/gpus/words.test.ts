import { expect, test } from 'vitest'
import { stateOf } from './words'

const card = { id: 'GPU-1', name: 'RTX 3090', bus: '0000:0a:00.0', apps: [] }
const found = { looked_at: 1, driver: '535.104.05', problem: null, cards: [card] }

test('a server says in one word how far it is', () => {
  expect(stateOf({ ...found, looked_at: null, driver: null, cards: [] }).word).toBe(
    'Not looked yet',
  )
  expect(stateOf({ ...found, problem: 'no card', cards: [] }).word).toBe('No card found')
  expect(stateOf({ ...found, problem: 'no driver' })).toEqual({
    word: 'Not ready',
    look: 'building',
  })
  expect(stateOf(found)).toEqual({ word: 'Ready', look: 'live' })
})
