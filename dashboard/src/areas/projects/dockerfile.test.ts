import { expect, test } from 'vitest'
import { newText } from './dockerfile'

test('the text is sent as it is written', () => {
  const text = 'FROM alpine\nCOPY <<EOF /a\n  deep\nEOF\n'
  expect(newText(text, undefined)).toBe(text)
  expect(newText('FROM alpine:3', 'FROM alpine')).toBe('FROM alpine:3')
})

test('nothing is sent without a text or a change', () => {
  expect(newText(null, undefined)).toBeUndefined()
  expect(newText('FROM alpine', 'FROM alpine')).toBeUndefined()
  // A field turns the line ends of Windows into its own.
  expect(newText('FROM a\nCMD b', 'FROM a\r\nCMD b')).toBeUndefined()
})
