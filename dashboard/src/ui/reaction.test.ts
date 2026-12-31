import { expect, test } from 'vitest'
import { COLS, isLit, wordWidth } from './dots'
import { reaction } from './reaction'

const at = (field: string, length = 0) => reaction({ word: 'HELLO', field, length })

test('the shutters close while someone types a password', () => {
  expect(at('password')).toEqual({ mood: 'hide', text: 'EYES SHUT', tone: 'plain' })
  expect(at('password', 3).text).toBe('***')
  // The display is not wider for a long password.
  expect(at('password', 80).text).toBe('*'.repeat(10))
  expect(at('email').mood).toBe('look')
  expect(at('').text).toBe('HELLO')
})

test('the answer of the server counts more than the field', () => {
  const answer = (status: 'pending' | 'error' | 'success') =>
    reaction({ word: 'HELLO', field: 'password', length: 3, status })
  expect(answer('pending').mood).toBe('look')
  expect(answer('error')).toEqual({ mood: 'no', text: 'TRY AGAIN', tone: 'failed' })
  expect(answer('success')).toEqual({ mood: 'glad', text: 'WELCOME', tone: 'live' })
})

test('every word fits on the display and has all its letters', () => {
  const fields = ['', 'email', 'username', 'name', 'code', 'password']
  const words = ['HELLO', 'NEW HERE?', 'COME IN'].flatMap((word) => [
    ...fields.map((field) => reaction({ word, field, length: 0 }).text),
    ...(['pending', 'error', 'success'] as const).map(
      (status) => reaction({ word, field: '', length: 0, status }).text,
    ),
  ])
  for (const word of [...words, '*'.repeat(10)]) {
    expect(wordWidth(word), word).toBeLessThanOrEqual(COLS)
    for (const letter of word.replaceAll(' ', '')) {
      const dots = Array.from({ length: COLS * 11 }, (_, i) =>
        isLit(letter, i % COLS, Math.floor(i / COLS)),
      )
      expect(dots.some(Boolean), letter).toBe(true)
    }
  }
})
