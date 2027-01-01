import { expect, test } from 'vitest'
import type { Engine } from './data'
import { extraIn, extrasOf, imageFor, imageWith } from './extras'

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
