import { expect, test } from 'vitest'
import type { Database, Engine, Place } from './data'
import {
  find,
  inOrder,
  memoryText,
  newDatabaseWith,
  ownComputer,
  processorText,
  versionsText,
} from './words'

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

test('the sign-in command allows an open address only where it has to', () => {
  const signIn = (url: string) => ownComputer(new URL(url), 'shop-db').signIn
  expect(signIn('https://deploy.example.com/databases/svc_1')).toBe(
    'podnest login https://deploy.example.com',
  )
  expect(signIn('http://203.0.113.7:3000/databases')).toBe(
    'podnest login http://203.0.113.7:3000 --allow-http',
  )
  expect(signIn('http://localhost:3000/')).toBe('podnest login http://localhost:3000')
})

test('the tunnel is opened by the short name, which is there only once', () => {
  const { open } = ownComputer(new URL('https://deploy.example.com'), 'shop-db-2')
  expect(open).toBe('podnest db shop-db-2')
})

test('the kinds that most people look for come first', () => {
  const all = ['clickhouse', 'redis', 'dragonfly', 'postgres'].map(
    (id) => ({ id, name: id }) as Engine,
  )
  expect(inOrder(all).map(({ id }) => id)).toEqual(['postgres', 'redis', 'clickhouse', 'dragonfly'])
})

test('the version to take is named', () => {
  expect(versionsText(['18', '19', '17'])).toBe('18 recommended, also 19, 17')
  expect(versionsText(['latest'])).toBe('Version latest')
})

test('the new database for moved data has the version of the image', () => {
  expect(newDatabaseWith('17')).toBe('with version 17 and the same image')
  expect(newDatabaseWith(null)).toContain('made from the official one')
})
