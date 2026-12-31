import { expect, test } from 'vitest'
import { exportAddress, readSearch } from './search'

const form = (fields: Record<string, string>) => {
  const data = new FormData()
  for (const [name, value] of Object.entries(fields)) data.set(name, value)
  return data
}

test('empty fields are left out', () => {
  expect(readSearch(form({ q: ' ', actor_type: '', from: '', to: '' }))).toEqual({})
})

test('both days count in full, in the time zone of the person', () => {
  const { from, to } = readSearch(form({ from: '2026-12-30', to: '2026-12-30' }))
  expect(from).toBe(new Date(2026, 11, 30).getTime())
  expect(to).toBe(new Date(2026, 11, 31).getTime() - 1)
})

test('the file holds the same records as the screen', () => {
  expect(exportAddress('csv', { q: 'a&b', actor_type: 'mcp' })).toBe(
    '/api/v1/audit-events/export?format=csv&q=a%26b&actor_type=mcp',
  )
})
