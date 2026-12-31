import { expect, test } from 'vitest'
import { zip } from './zip'

test('a zip file holds each file with its name, length and checksum', () => {
  const bytes = zip(
    { 'shop/compose.yaml': '123456789', 'shop/Büro.txt': 'ü' },
    new Date(2026, 11, 31, 13, 5, 8),
  )
  const view = new DataView(bytes.buffer)
  const text = (at: number, length: number) =>
    new TextDecoder().decode(bytes.subarray(at, at + length))

  expect(view.getUint32(0, true)).toBe(0x04034b50)
  expect(view.getUint16(6, true)).toBe(0x0800)
  expect(view.getUint16(10, true)).toBe((13 << 11) | (5 << 5) | 4)
  expect(view.getUint16(12, true)).toBe((46 << 9) | (12 << 5) | 31)
  // The known checksum of these nine digits.
  expect(view.getUint32(14, true)).toBe(0xcbf43926)
  expect(view.getUint32(18, true)).toBe(9)
  expect(text(30, 26)).toBe('shop/compose.yaml123456789')

  const end = bytes.length - 22
  expect(view.getUint32(end, true)).toBe(0x06054b50)
  expect(view.getUint16(end + 10, true)).toBe(2)
  const list = view.getUint32(end + 16, true)
  expect(view.getUint32(list, true)).toBe(0x02014b50)
  const second = list + 46 + 'shop/compose.yaml'.length
  const start = view.getUint32(second + 42, true)
  expect(view.getUint32(start, true)).toBe(0x04034b50)
  expect(view.getUint32(start + 18, true)).toBe(2)
  expect(text(start + 30, 16)).toBe('shop/Büro.txtü')
})
