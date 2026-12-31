import { expect, test } from 'vitest'
import { cores, rowsOf } from './usage'

const sample = (cpu_milli: number, memory: number) => ({
  at: 0,
  cpu_milli,
  memory_bytes: memory * 1024 ** 2,
  disk_bytes: 0,
  net_in: 0,
  net_out: 0,
})

test('the last value is the first of the list, and the highest can be older', () => {
  expect(rowsOf([sample(350, 200), sample(1800, 340.4), sample(20, 1)])).toEqual([
    { name: 'CPU', last: '0.35 cores', highest: '1.8 cores' },
    { name: 'Memory', last: '200 MB', highest: '340 MB' },
  ])
})

test('one core is not several', () => {
  expect(cores(1000)).toBe('1 core')
  expect(cores(0)).toBe('0 cores')
})
