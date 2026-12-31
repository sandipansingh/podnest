import { expect, test } from 'vitest'
import { ApiError } from '../../api/client'
import { explain } from './passkey'

const named = (name: string) => new DOMException('The words of the browser', name)

test('says in plain words what the browser refused', () => {
  expect(explain(named('NotAllowedError')).message).toContain('was not confirmed')
  expect(explain(named('InvalidStateError')).message).toContain('already has a passkey')
  expect(explain(named('SecurityError')).message).toContain('address')
  expect(explain(new TypeError('x is undefined')).message).toContain('could not use a passkey')
})

test('keeps what the server says', () => {
  const error = new ApiError('conflict', 'Passkeys need a domain for the dashboard.')
  expect(explain(error)).toBe(error)
})
