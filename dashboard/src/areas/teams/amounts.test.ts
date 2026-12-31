import { expect, test } from 'vitest'
import { amountsInWords, changedAmounts, readAmounts } from './amounts'

const form = (fields: Record<string, string>) => {
  const data = new FormData()
  for (const [name, value] of Object.entries(fields)) data.set(name, value)
  return data
}

test('an empty field is no limit', () => {
  expect(readAmounts(form({ cpu_milli: '1.5', memory_mb: ' ', services_max: '0' }))).toEqual({
    cpu_milli: 1500,
    memory_mb: null,
    services_max: 0,
  })
})

test('parts of a core do not get lost in rounding', () => {
  expect(readAmounts(form({ cpu_milli: '0.29' })).cpu_milli).toBe(290)
})

test('only what is different is sent, so a change by somebody else is not overwritten', () => {
  const old = { cpu_milli: 1000, memory_mb: 512, services_max: null }
  expect(changedAmounts(old, { cpu_milli: 1000, memory_mb: null, services_max: null })).toEqual({
    memory_mb: null,
  })
})

test('amounts are said in words', () => {
  expect(amountsInWords({ cpu_milli: 500, memory_mb: 2048, services_max: 1 })).toEqual([
    '0.5 processor cores',
    '2 GB memory',
    '1 service',
  ])
  expect(amountsInWords({ cpu_milli: 1000, memory_mb: 1500, services_max: 3 })).toEqual([
    '1 processor core',
    '1500 MB memory',
    '3 services',
  ])
})
