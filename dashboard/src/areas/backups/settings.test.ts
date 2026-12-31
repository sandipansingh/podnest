import { expect, test } from 'vitest'
import { changedSettings, mustFill, newSettings } from './settings'

const fields = [
  { id: 'host', name: 'Server', help: '', secret: false, required: true },
  { id: 'port', name: 'Port', help: '', secret: false, required: false },
  { id: 'password', name: 'Password', help: '', secret: true, required: false },
]
const saved = [
  { name: 'host', secret: false, value: 'a.example.com' },
  { name: 'port', secret: false, value: '2222' },
  { name: 'password', secret: true, value: null },
]
const same = { host: 'a.example.com', port: '2222', password: '' }

test('a new store sends only what is filled in', () => {
  expect(newSettings(fields, { host: 'a', port: ' ', password: ' with spaces ' })).toEqual({
    host: 'a',
    password: ' with spaces ',
  })
})

test('an edit sends only what changed', () => {
  expect(changedSettings(fields, saved, same, [])).toBeUndefined()
  expect(changedSettings(fields, saved, { ...same, password: 'new' }, [])).toEqual({
    password: 'new',
  })
  expect(changedSettings(fields, saved, { ...same, port: '' }, [])).toEqual({ port: null })
  expect(changedSettings(fields, saved, same, ['password'])).toEqual({ password: null })
})

test('a new address needs the saved password again', () => {
  const [host, port, password] = fields as [any, any, any]
  expect(mustFill(host, fields, saved, same, [])).toBe(true)
  expect(mustFill(port, fields, saved, same, [])).toBe(false)
  expect(mustFill(password, fields, saved, same, [])).toBe(false)
  const moved = { ...same, host: 'b.example.com' }
  expect(mustFill(password, fields, saved, moved, [])).toBe(true)
  expect(mustFill(password, fields, saved, moved, ['password'])).toBe(false)
  expect(mustFill(password, fields, [], moved, [])).toBe(false)
})
