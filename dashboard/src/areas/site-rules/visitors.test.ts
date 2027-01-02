import { expect, test } from 'vitest'
import { sharedInWords, textOfChoice } from './visitors'

test('says who may visit, and when an environment follows its project', () => {
  const guest = { access: 'password' as const, username: 'guest' }
  expect(textOfChoice(null, false)).toBe('Everyone, unless an app says otherwise')
  expect(textOfChoice(guest, false)).toBe('People with the password of guest')
  expect(textOfChoice(null, true, guest)).toBe('As the project: people with the password of guest')
  expect(textOfChoice({ access: 'open' }, true, guest)).toBe(
    'Everyone, unless an app says otherwise',
  )
})

test('an app says what it gets from above', () => {
  expect(sharedInWords({ access: 'sign_in' }, true, 'app')).toBe(
    'The environment of this app asks all visitors to sign in to Podnest. Change that in the settings of the project.',
  )
  expect(sharedInWords({ access: 'password', username: 'guest' }, false, 'app')).toContain(
    'A password of this app takes its place.',
  )
})
