import { expect, test } from 'vitest'
import { matching } from './suggestions'

const zones = ['America/New_York', 'Asia/Kolkata', 'Asia/Tokyo', 'UTC', 'America/Asiatown']

test('nothing typed shows all', () => {
  expect(matching(zones, ' ')).toEqual(zones)
})

test('those that start with it come first, then those that contain it', () => {
  expect(matching(zones, 'asia')).toEqual(['Asia/Kolkata', 'Asia/Tokyo', 'America/Asiatown'])
  expect(matching(zones, 'KOLK')).toEqual(['Asia/Kolkata'])
})

test('a space finds what is written with a line', () => {
  expect(matching(zones, 'new york')).toEqual(['America/New_York'])
})

test('a very long list is cut', () => {
  const many = Array.from({ length: 700 }, (_, i) => `repo-${i}`)
  expect(matching(many, 'repo')).toHaveLength(100)
})
