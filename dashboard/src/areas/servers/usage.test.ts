import { expect, test } from 'vitest'
import type { ServerUsage } from '../../api/schema'
import { amountOf, isFresh, isFull, sizeOf, swapOf } from './usage'

const GB = 1024 ** 3
const sample = (at: number, cpu_milli: number, sized = true): ServerUsage => ({
  at,
  cpu_milli,
  memory_bytes: 2 * GB,
  disk_bytes: 20 * GB,
  net_in: 0,
  net_out: 0,
  cpu_total_milli: sized ? 4000 : null,
  memory_total_bytes: sized ? 8 * GB : null,
  disk_total_bytes: sized ? 80 * GB : null,
})

test('an amount says how much of the server is used', () => {
  expect(amountOf(sample(0, 1000), 'cpu')).toEqual({ used: '1 core', total: '4 cores', part: 0.25 })
  expect(amountOf(sample(0, 0), 'memory')).toEqual({ used: '2 GB', total: '8 GB', part: 0.25 })
  // Two clocks: a server can seem to use a little more than it has.
  expect(amountOf(sample(0, 4100), 'cpu').part).toBe(1)
})

test('an older sample does not know what the server has', () => {
  const none = { total: undefined, part: undefined }
  expect(amountOf(sample(0, 350, false), 'cpu')).toEqual({ used: '0.35 cores', ...none })
})

test('a number from long ago does not count for now', () => {
  expect(isFresh(sample(0, 1), 4 * 60_000)).toBe(true)
  expect(isFresh(sample(0, 1), 6 * 60_000)).toBe(false)
})

test('the size of a server is only told if it is known', () => {
  expect(sizeOf(sample(0, 1))).toBe('4 cores, 8 GB')
  expect(sizeOf(sample(0, 1, false))).toBeUndefined()
})

test('only a disk can be almost full, as only a disk has an alert', () => {
  expect(isFull('disk', 0.8)).toBe(true)
  expect(isFull('disk', 0.79)).toBe(false)
  expect(isFull('disk', undefined)).toBe(false)
  expect(isFull('memory', 0.95)).toBe(false)
})

test('swap is shown only if the server has some', () => {
  const one = { swap_bytes: 1.2 * GB, swap_total_bytes: 2 * GB } as ServerUsage
  expect(swapOf(one)).toBe('Swap: 1.2 GB of 2 GB')
  expect(swapOf({ ...one, swap_bytes: 0, swap_total_bytes: 0 })).toBeUndefined()
  expect(swapOf({ ...one, swap_bytes: null, swap_total_bytes: null })).toBeUndefined()
})
