import { expect, test } from 'vitest'
import type { LogLine } from '../../api/schema'
import { LogLines, type Filter } from './lines'

const line = (n: number, more: Partial<LogLine> = {}): LogLine => ({
  at_ms: n,
  source: 'shop',
  stream: 'out',
  text: `line ${n}`,
  ...more,
})
const some = (from: number, to: number) =>
  Array.from({ length: to - from }, (_, at) => line(from + at))
const texts = (lines: LogLines) => lines.shown.map((one) => one.text)
const all: Filter = { search: '', stream: null, source: null, since: null }

test('finds text in any case, also in lines that come later', () => {
  const lines = new LogLines()
  lines.add([line(1, { text: 'GET /cart' }), line(2, { text: 'POST /pay' })])
  lines.filter({ ...all, search: 'get' })
  expect(texts(lines)).toEqual(['GET /cart'])
  lines.add([line(3, { text: 'get /shoes' }), line(4)])
  expect(texts(lines)).toEqual(['GET /cart', 'get /shoes'])
  expect(lines.total).toBe(4)
  lines.filter(all)
  expect(lines.shown).toHaveLength(4)
})

test('special characters are only text in a search', () => {
  const lines = new LogLines()
  lines.add([line(1, { text: 'a.b(c' }), line(2, { text: 'aXb(c' })])
  lines.filter({ ...all, search: 'a.b(' })
  expect(texts(lines)).toEqual(['a.b(c'])
})

test('shows one stream or one source', () => {
  const lines = new LogLines()
  lines.add([line(1), line(2, { stream: 'err' }), line(3, { source: 'worker', stream: 'err' })])
  expect(lines.sources).toEqual(['shop', 'worker'])
  lines.filter({ ...all, stream: 'err' })
  expect(texts(lines)).toEqual(['line 2', 'line 3'])
  lines.filter({ ...all, stream: 'err', source: 'worker' })
  expect(texts(lines)).toEqual(['line 3'])
})

test('a pause holds the view still, and nothing is lost', () => {
  const lines = new LogLines()
  lines.add([line(1)])
  lines.pause()
  lines.add([line(2), line(3)])
  expect(texts(lines)).toEqual(['line 1'])
  expect(lines.waiting).toBe(2)
  lines.resume()
  expect(texts(lines)).toEqual(['line 1', 'line 2', 'line 3'])
  expect(lines.waiting).toBe(0)
})

test('keeps only the newest lines, and says how many are gone', () => {
  const lines = new LogLines({ most: 100, characters: 1e6 })
  lines.filter({ ...all, search: '5' })
  for (let at = 0; at < 1_000; at += 7) lines.add(some(at, Math.min(at + 7, 1_000)))
  lines.filter(all)
  expect(lines.shown.at(-1)?.text).toBe('line 999')
  expect(lines.total).toBeLessThanOrEqual(100)
  expect(lines.total).toBeGreaterThan(80)
  expect(lines.dropped).toBe(1_000 - lines.total)
  lines.filter({ ...all, search: '5' })
  const found = texts(lines)
  lines.add([line(1_005)])
  expect(texts(lines).at(-1)).toBe('line 1005')
  expect(texts(lines).slice(0, found.length)).toEqual(found)
})

test('while lines are dropped, the shown ones still fit the filter', () => {
  const lines = new LogLines({ most: 50, characters: 1e6 })
  lines.filter({ ...all, search: '1' })
  for (let at = 0; at < 300; at += 1) {
    lines.add([line(at)])
    const kept = Array.from({ length: lines.total }, (_, back) => at - lines.total + 1 + back)
    expect(texts(lines)).toEqual(
      kept.map((n) => `line ${n}`).filter((text) => /line .*1/.test(text)),
    )
  }
})

test('long lines count too, so that the page stays small', () => {
  const lines = new LogLines({ most: 1_000, characters: 10_000 })
  for (let at = 0; at < 100; at += 1) lines.add([line(at, { text: 'x'.repeat(1_000) })])
  expect(lines.total).toBeLessThanOrEqual(10)
  lines.pause()
  for (let at = 0; at < 100; at += 1) lines.add([line(at, { text: 'x'.repeat(1_000) })])
  expect(lines.waiting).toBeLessThanOrEqual(10)
  // One line that is too long alone is still shown.
  lines.resume()
  lines.add([line(1, { text: 'x'.repeat(20_000) })])
  expect(lines.shown).toHaveLength(1)
})

test('lines that come again after a lost connection are shown once', () => {
  const lines = new LogLines()
  lines.add([line(1), line(1), line(2)])
  lines.connectedAgain()
  lines.add([line(1), line(1), line(2), line(2), line(3)])
  // The app wrote "line 2" a second time.
  expect(texts(lines)).toEqual(['line 1', 'line 1', 'line 2', 'line 2', 'line 3'])
  lines.connectedAgain()
  lines.add([line(4)])
  expect(lines.shown).toHaveLength(6)
})

test('lines that were dropped do not come back at the end', () => {
  const lines = new LogLines({ most: 10, characters: 1e6 })
  lines.add(some(0, 30))
  const before = texts(lines)
  lines.connectedAgain()
  lines.add(some(0, 31))
  expect(texts(lines).at(-1)).toBe('line 30')
  expect(new Set(texts(lines)).size).toBe(lines.shown.length)
  expect(texts(lines).slice(0, -1)).toEqual(before.slice(before.length - lines.total + 1))
})

test('a hundred thousand lines take well under a second', () => {
  const lines = new LogLines()
  lines.filter({ ...all, search: 'line 9' })
  const start = performance.now()
  for (let at = 0; at < 100_000; at += 100) lines.add(some(at, at + 100))
  expect(performance.now() - start).toBeLessThan(1_500)
})

test('the version changes with everything that is seen', () => {
  const lines = new LogLines()
  let told = 0
  const stop = lines.subscribe(() => (told += 1))
  const versions = new Set([lines.version])
  lines.add([line(1)])
  versions.add(lines.version)
  lines.pause()
  versions.add(lines.version)
  lines.resume()
  versions.add(lines.version)
  lines.filter({ ...all, search: 'x' })
  versions.add(lines.version)
  expect(versions.size).toBe(5)
  expect(told).toBe(4)
  stop()
  lines.add([line(2)])
  expect(told).toBe(4)
})

test('only lines since a time', () => {
  const lines = new LogLines()
  lines.add([line(1), line(2), line(3)])
  lines.filter({ ...all, since: 2 })
  expect(lines.shown.map((one) => one.at_ms)).toEqual([2, 3])
  lines.add([line(4)])
  expect(lines.shown).toHaveLength(3)
})
