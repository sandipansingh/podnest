import { expect, test } from 'vitest'
import type { UsageHistory, UsageStep } from '../../api/schema'
import { axisOf, bytes, cores, isGap, latest, lineOf, perSecond, piecesOf, spanOf } from './usage'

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
  const points = lineOf(history([step(0), step(12, { cpu_milli: 1000 })]), 'cpu')
  expect(points.map(({ count, highest }) => [count, highest])).toEqual([
    [100, 900],
    [1000, 900],
  ])
})

const names = (one: Partial<UsageStep>, kind: 'cpu' | 'memory' | 'sent', limit?: number) =>
  axisOf(history([step(0, one)]), kind, limit).ticks.map(({ name }) => name)

test('the axis has round numbers', () => {
  expect(names({ cpu_milli: 950 }, 'cpu')).toEqual(['0 cores', '0.5 cores', '1 cores'])
  expect(names({ cpu_milli: 0 }, 'cpu')).toEqual(['0 cores', '0.01 cores', '0.02 cores'])
  expect(names({ memory_bytes: 655 * MB }, 'memory')).toEqual(['0 MB', '400 MB', '800 MB'])
  expect(names({ memory_bytes: 900 * MB }, 'memory')).toEqual(['0 GB', '0.5 GB', '1 GB'])
  expect(names({ net_out_bytes: 720 * 700 * 1024 }, 'sent')).toEqual([
    '0 KB/s',
    '400 KB/s',
    '800 KB/s',
  ])
})

test('the axis ends at the limit, or at what the server has', () => {
  const low = { memory_bytes: 90 * MB }
  expect(names(low, 'memory', 1024 * MB)).toEqual(['0 GB', '0.5 GB', '1 GB'])
  expect(names(low, 'memory', 512 * MB)).toEqual(['0 MB', '200 MB', '400 MB', '512 MB'])
  const server = { memory_total_bytes: 31.3 * 1024 * MB }
  expect(names(server, 'memory')).toEqual(['0 GB', '10 GB', '20 GB', '31 GB'])
  expect(names({ cpu_total_milli: 4000 }, 'cpu')).toEqual(['0 cores', '2 cores', '4 cores'])
})

test('a line above a limit that came later is not cut off', () => {
  const axis = axisOf(history([step(0, { memory_bytes: 700 * MB })]), 'memory', 512 * MB)
  expect(axis).toMatchObject({ top: 800 * MB, limit: 512 * MB })
})

test('a chart begins with the first measurement, and ends now', () => {
  const at = ({ start, end }: { start: number; end: number }) => [start / MINUTE, end / MINUTE]
  expect(at(spanOf(history([step(0), step(708)])))).toEqual([0, 708])
  // It stopped, and the time since is a gap.
  expect(at(spanOf(history([step(0), step(300)])))).toEqual([0, 720])
  // One that was just made is a dot at the end.
  expect(at(spanOf(history([step(708)])))).toEqual([588, 708])
})

test('what it uses now is only said while it is measured', () => {
  const one = [step(12, { cpu_milli: 420 })]
  expect(latest(history(one, 24), 'cpu')).toBe('0.42 cores')
  expect(latest(history(one, 60), 'cpu')).toBeUndefined()
  expect(latest(history([]), 'cpu')).toBeUndefined()
})

test('traffic is shown for each second, also in a step that has only begun', () => {
  const items = [step(0, { net_in_bytes: 720 * MB }), step(12, { net_in_bytes: 120 * MB })]
  const points = lineOf(history(items, 14), 'received')
  expect(points.map(({ count }) => count)).toEqual([MB, MB])
})

test('a time without a measurement is a gap in the line', () => {
  const points = lineOf(history([0, 12, 24, 48, 60].map((at) => step(at))), 'cpu')
  expect(piecesOf(points, 12 * MINUTE).map((piece) => piece.length)).toEqual([3, 2])
  expect(isGap(6 * MINUTE, 12 * MINUTE)).toBe(false)
  expect(isGap(9 * MINUTE, 12 * MINUTE)).toBe(true)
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
