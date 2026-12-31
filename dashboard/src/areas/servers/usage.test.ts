import { expect, test } from 'vitest'
import type { ServerUsage } from '../../api/schema'
import { amountOf, bytes, cores, isFresh, isFull, lineOf, piecesOf, sizeOf } from './usage'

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
  expect(lineOf([sample(0, 1000, false)], 'cpu').top).toBe(1200)
})

test('the line starts with the oldest and ends at what the server has', () => {
  const { points, top } = lineOf([sample(60_000, 5), sample(0, 9)], 'cpu')
  expect(points).toEqual([
    { at: 0, count: 9 },
    { at: 60_000, count: 5 },
  ])
  expect(top).toBe(4000)
})

test('a time without samples is a gap in the line', () => {
  const points = [0, 1, 2, 30, 31].map((minute) => ({ at: minute * 60_000, count: 1 }))
  expect(piecesOf(points).map((piece) => piece.length)).toEqual([3, 2])
  expect(piecesOf([])).toEqual([])
})

test('small amounts stay readable', () => {
  expect(cores(0)).toBe('0 cores')
  expect(cores(1000)).toBe('1 core')
  expect(bytes(0)).toBe('0 MB')
  expect(bytes(300 * 1024 ** 2)).toBe('300 MB')
  expect(bytes(1023 * 1024 ** 2)).toBe('1 GB')
  expect(bytes(28.8 * GB)).toBe('29 GB')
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
