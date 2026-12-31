import { expect, test } from 'vitest'
import type { ServerUsage } from '../../api/schema'
import { bytes, cores, rowsOf } from './usage'

const GB = 1024 ** 3
const sample = (cpu_milli: number, memory: number): ServerUsage => ({
  at: 0,
  cpu_milli,
  memory_bytes: memory * GB,
  disk_bytes: 20 * GB,
  net_in: 0,
  net_out: 0,
})

test('the last value is the first of the list, and the highest can be older', () => {
  expect(rowsOf([sample(350, 2), sample(1800, 3.4), sample(20, 1)])).toEqual([
    { name: 'CPU', last: '0.35 cores', highest: '1.8 cores' },
    { name: 'Memory', last: '2 GB', highest: '3.4 GB' },
    { name: 'Disk', last: '20 GB', highest: '20 GB' },
  ])
})

test('small amounts stay readable', () => {
  expect(cores(0)).toBe('0 cores')
  expect(cores(1000)).toBe('1 core')
  expect(bytes(0)).toBe('0 MB')
  expect(bytes(300 * 1024 ** 2)).toBe('300 MB')
  expect(bytes(1023 * 1024 ** 2)).toBe('1 GB')
})
