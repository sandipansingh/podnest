import { expect, test } from 'vitest'
import { linesOf } from './dashboard-addresses'

test('addresses can stand on lines or between commas', () => {
  expect(linesOf(' 203.0.113.7\n\n10.0.0.0/8, 2001:db8::/32\n')).toEqual([
    '203.0.113.7',
    '10.0.0.0/8',
    '2001:db8::/32',
  ])
  expect(linesOf(' \n')).toEqual([])
})
