import { expect, test } from 'vitest'
import { clean, forFile } from './clean'

test('colors and other terminal commands are taken out', () => {
  expect(clean('\u001B[32mready\u001B[0m in \u001B[1;33m3 ms\u001B[m')).toBe('ready in 3 ms')
  expect(clean('\u001B]0;a title\u0007text \u001B]8;;http://x\u001B\\link')).toBe('text link')
  expect(clean('\u001B[2J\u001B[Hhello\u001B7')).toBe('hello')
})

test('control characters cannot hide text', () => {
  expect(clean('secret\rOK')).toBe('secret OK')
  expect(clean('a\bb\u0000c\u009Bd')).toBe('abcd')
  // These turn the direction of the text around.
  expect(clean('abc\u202Etxt.exe\u2066')).toBe('abctxt.exe')
  expect(clean('a\tb')).toBe('a\tb')
})

test('HTML and other languages stay as they are', () => {
  expect(clean('<b>שלום 你好 🎉</b>')).toBe('<b>שלום 你好 🎉</b>')
})

test('a very long line without an end is still quick', () => {
  const start = performance.now()
  clean('\u001B['.repeat(100_000))
  clean('\u001B]'.repeat(100_000))
  clean(`\u001B[${'1'.repeat(200_000)}`)
  expect(performance.now() - start).toBeLessThan(500)
})

test('a file has one line per log line, with its time', () => {
  const line = {
    at_ms: 1_798_675_201_234,
    source: 'shop',
    stream: 'err',
    text: 'no\u2028pe',
  } as const
  expect(forFile([line, { ...line, text: 'two', stream: 'out' }])).toBe(
    '2026-12-31T00:00:01.234Z shop err no pe\n2026-12-31T00:00:01.234Z shop out two\n',
  )
})
