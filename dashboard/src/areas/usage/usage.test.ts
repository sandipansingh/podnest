import { expect, test } from 'vitest'
import type { UsageHistory, UsageStep } from '../../api/schema'
import { bytes, cores, lineOf, perSecond, piecesOf } from './usage'

const MINUTE = 60_000
const MB = 1024 ** 2

const step = (minute: number, more: Partial<UsageStep> = {}): UsageStep => ({
  at: minute * MINUTE,
  cpu_milli: 100,
  cpu_highest_milli: 900,
  memory_bytes: 0,
  memory_highest_bytes: 0,
  disk_bytes: 0,
  net_in_bytes: 0,
  net_out_bytes: 0,
  ...more,
})

const history = (items: UsageStep[], to = 720): UsageHistory => ({
  on: true,
  from: 0,
  to: to * MINUTE,
  step_ms: 12 * MINUTE,
  items,
})

test('the line shows the average, and knows the busiest minute', () => {
  const { points, top } = lineOf(history([step(0), step(12, { cpu_milli: 1000 })]), 'cpu')
  expect(points.map(({ count, highest }) => [count, highest])).toEqual([
    [100, 900],
    [1000, 900],
  ])
  expect(top).toBe(1200)
})

test('the line of a server ends at what the server has', () => {
  expect(lineOf(history([step(0, { cpu_total_milli: 4000 })]), 'cpu').top).toBe(4000)
})

test('traffic is shown for each second, also in a step that has only begun', () => {
  const items = [step(0, { net_in_bytes: 720 * MB }), step(12, { net_in_bytes: 120 * MB })]
  const { points } = lineOf(history(items, 14), 'received')
  expect(points.map(({ count }) => count)).toEqual([MB, MB])
})

test('a time without a measurement is a gap in the line', () => {
  const { points } = lineOf(history([0, 12, 24, 48, 60].map((at) => step(at))), 'cpu')
  expect(piecesOf(points, 12 * MINUTE).map((piece) => piece.length)).toEqual([3, 2])
  expect(piecesOf([], MINUTE)).toEqual([])
  const late = [0, 1, 3, 7].map((minute) => ({ at: minute * MINUTE, count: 1, highest: 1 }))
  expect(piecesOf(late, MINUTE).map((piece) => piece.length)).toEqual([3, 1])
})

test('small amounts stay readable', () => {
  expect(cores(0)).toBe('0 cores')
  expect(cores(1000)).toBe('1 core')
  expect(bytes(0)).toBe('0 MB')
  expect(bytes(300 * MB)).toBe('300 MB')
  expect(bytes(1023 * MB)).toBe('1 GB')
  expect(bytes(28.8 * 1024 * MB)).toBe('29 GB')
  expect(perSecond(0)).toBe('0 KB/s')
  expect(perSecond(1536)).toBe('1.5 KB/s')
  expect(perSecond(3 * MB)).toBe('3 MB/s')
})
