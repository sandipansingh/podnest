import { expect, test } from 'vitest'
import type { Engine } from './data'
import { extraIn, extrasOf, imageFor, imageWith, removeBefore, removeFirst } from './extras'

test('an extra brings the image that fits the version', () => {
  expect(imageWith('pgvector', '17')).toBe('pgvector/pgvector:pg17')
  expect(imageWith('postgis', '18')).toBe('postgis/postgis:18-3.6')
  expect(imageWith('postgis', '19')).toBe('postgis/postgis:19-3.7')
  expect(imageWith('pgvector', '17-alpine')).toBeUndefined()
})

test('only PostgreSQL has extras, and only for versions with an image', () => {
  const engine = (id: string) => ({ id }) as Engine
  expect(extrasOf(engine('postgres'), '17')).toBe(true)
  expect(extrasOf(engine('postgres'), '17-alpine')).toBe(false)
  expect(extrasOf(engine('postgres'), undefined)).toBe(false)
  expect(extrasOf(engine('mysql'), '17')).toBe(false)
  expect(extrasOf(undefined, '17')).toBe(false)
})

test('an image is known only for its own version', () => {
  expect(extraIn('pgvector/pgvector:pg17', '17')).toBe('pgvector')
  expect(extraIn('postgis/postgis:17-3.5', '17')).toBeUndefined()
  expect(extraIn('pgvector/pgvector:pg17', '18')).toBeUndefined()
  expect(extraIn(undefined, '17')).toBeUndefined()
})

test('an update keeps the extra', () => {
  expect(imageFor('pgvector/pgvector:pg17', '17', '18')).toBe('pgvector/pgvector:pg18')
  expect(imageFor('postgis/postgis:18-3.6', '18', '19')).toBe('postgis/postgis:19-3.7')
  expect(imageFor('someone/postgres:17', '17', '18')).toBeUndefined()
})

test('an extra that goes away must leave the database first', () => {
  const [vector, maps] = ['pgvector/pgvector:pg17', 'postgis/postgis:17-3.6']
  expect(removeFirst(vector, undefined)).toBe('DROP EXTENSION IF EXISTS vector')
  expect(removeFirst(vector, maps)).toBe('DROP EXTENSION IF EXISTS vector')
  expect(removeFirst(maps, undefined)).toContain(
    'postgis_tiger_geocoder, postgis_topology, postgis',
  )
  expect(removeFirst('postgis/postgis:17-3.5', maps)).toBeUndefined()
  expect(removeFirst(undefined, maps)).toBeUndefined()
  expect(removeFirst('someone/postgres:17', undefined)).toBeUndefined()
})

test('PostGIS has one part less from version 19 on', () => {
  const maps = 'postgis/postgis:18-3.6'
  expect(removeBefore(maps, '18', '19')).toBe('DROP EXTENSION IF EXISTS postgis_tiger_geocoder')
  expect(removeBefore(maps, '17', '18')).toBeUndefined()
  expect(removeBefore('pgvector/pgvector:pg18', '18', '19')).toBeUndefined()
  expect(removeBefore(undefined, '18', '19')).toBeUndefined()
})
