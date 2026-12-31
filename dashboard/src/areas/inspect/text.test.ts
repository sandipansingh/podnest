import { expect, test } from 'vitest'
import { contentUrl, inside, size, steps } from './place'
import { readText, toBase64, writeText } from './text'

const bytes = (text: string) => new TextEncoder().encode(text)

test('a text comes back exactly as it was', () => {
  for (const text of ['', 'a\nb\n', 'a\r\nb\r\n', 'ü\n\n', '\uFEFFwith a mark\n', 'no end']) {
    const read = readText(bytes(text))
    expect(read, text).toBeDefined()
    expect(read!.text).not.toContain('\r')
    expect(writeText(read!)).toEqual(bytes(text))
  }
})

test('what a text field would damage is not opened in one', () => {
  expect(readText(new Uint8Array([0xff, 0xfe]))).toBeUndefined()
  for (const text of ['a\0b', 'a\r\nb\n', 'a\rb']) {
    expect(readText(bytes(text)), JSON.stringify(text)).toBeUndefined()
  }
})

test('large content becomes base64', () => {
  const large = new Uint8Array(100_000).fill(200)
  expect(Uint8Array.from(atob(toBase64(large)), (c) => c.charCodeAt(0))).toEqual(large)
})

test('paths and sizes are written for people', () => {
  expect(inside('', 'a')).toBe('a')
  expect(inside('a/b', 'c')).toBe('a/b/c')
  expect(steps('')).toEqual([])
  expect(steps('a/b')).toEqual([
    { name: 'a', path: 'a' },
    { name: 'b', path: 'a/b' },
  ])
  expect(contentUrl('svc_1', 'vol_1', 'a b/&?#')).toBe(
    '/api/v1/services/svc_1/files/content?volume_id=vol_1&path=a+b%2F%26%3F%23',
  )
  expect([0, 1023, 1024, 15_000, 5 * 1024 ** 3].map(size)).toEqual([
    '0 B',
    '1023 B',
    '1.0 KB',
    '15 KB',
    '5.0 GB',
  ])
})
