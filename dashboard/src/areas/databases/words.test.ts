import { expect, test } from 'vitest'
import type { Database, Place } from './data'
import { find, memoryText, processorText } from './words'

test('memory reads as a person says it', () => {
  expect(memoryText(undefined)).toBe('1 GB')
  expect(memoryText(512)).toBe('512 MB')
  expect(memoryText(2048)).toBe('2 GB')
  expect(memoryText(1536)).toBe('1.5 GB')
  expect(memoryText(1500)).toBe('1500 MB')
})

test('the processor limit reads as cores', () => {
  expect(processorText(undefined)).toBe('No limit')
  expect(processorText(1000)).toBe('1 core')
  expect(processorText(500)).toBe('0.5 cores')
})

test('a database is found by its name, its kind and its project', () => {
  const place = {
    project: { name: 'Shop' },
    environment: { id: 'env_1', name: 'production' },
  } as Place
  const orders = {
    name: 'Orders',
    environment_id: 'env_1',
    database: { engine_name: 'PostgreSQL', version: '17' },
  } as Database
  const cache = {
    name: 'Cache',
    environment_id: 'env_2',
    database: { engine_name: 'Redis', version: '8' },
  } as Database
  const all = [orders, cache]
  expect(find(all, [place], ' ')).toEqual(all)
  expect(find(all, [place], 'ORD')).toEqual([orders])
  expect(find(all, [place], 'redis 8')).toEqual([cache])
  expect(find(all, [place], 'shop / prod')).toEqual([orders])
  expect(find(all, [place], 'mysql')).toEqual([])
})
