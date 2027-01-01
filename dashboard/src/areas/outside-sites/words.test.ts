import { expect, test } from 'vitest'
import { addressOf, portOf, stateOf } from './words'

test('a state says whether visitors get in', () => {
  const word = (active: boolean, problem: string | null) =>
    stateOf({ active, problem, checked_at: 1 }).word
  expect(word(true, null)).toBe('Works')
  expect(word(true, 'It is an address of this server.')).toBe('Needs a look')
  expect(word(false, 'No DNS record yet.')).toBe('Waiting')
  expect(word(false, null)).toBe('Checking')
})

test('a port that is none becomes 0, which the server refuses', () => {
  expect(['8123', '', '80a', '-1'].map(portOf)).toEqual([8123, 0, 0, 0])
})

test('the address is written like a link', () => {
  const site = { scheme: 'https', address: '10.0.0.5', port: 8006 } as Parameters<
    typeof addressOf
  >[0]
  expect(addressOf(site)).toBe('https://10.0.0.5:8006')
})
