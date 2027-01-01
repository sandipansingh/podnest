import { expect, test } from 'vitest'
import type { RoomyApp } from '../../api/schema'
import { findings, unknown } from './words'

const app: RoomyApp = {
  id: 'svc_1',
  name: 'Old',
  project_id: 'prj_1',
  project_name: 'Shop',
  environment_name: 'Production',
  unvisited: null,
  memory: null,
}

test('says what programs asked for, so that an API is not called forgotten', () => {
  const unvisited = { days: 30, requests: 1200, memory_bytes: 200 * 1024 ** 2 }
  expect(findings({ ...app, unvisited })[0]?.what).toBe(
    'No person opened a page in 30 days. It uses 200 MB of memory. Programs asked 1,200 times, such as search engines or users of an API.',
  )
  const silent = { days: 14, requests: 0, memory_bytes: null }
  expect(findings({ ...app, unvisited: silent })[0]?.what).toBe(
    'No person opened a page in 14 days.',
  )
})

test('names a limit that is enough', () => {
  const memory = { limit_mb: 2048, most_mb: 300, enough_mb: 512, days: 10 }
  const [found] = findings({ ...app, memory })
  expect(found?.what).toBe('It may use 2 GB of memory, but never used more than 300 MB in 10 days.')
  expect(found?.todo).toContain('A limit of 512 MB is enough.')
})

test('says what it could not judge', () => {
  const all = { apps: [], running: 3, measured: 3, counted: 3 }
  expect(unknown(all)).toEqual([])
  expect(unknown({ ...all, counted: 1 })).toHaveLength(1)
})
