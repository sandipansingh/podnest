import { afterEach, expect, test, vi } from 'vitest'
import { codeOf } from '../../api/client'
import type { LogLine } from '../../api/schema'
import { readLog } from './log'

const line = (text: string): LogLine => ({ at_ms: 1, source: 'build', stream: 'out', text })
const event = (text: string) => `data: ${JSON.stringify(line(text))}\n\n`

/** An answer that arrives in these pieces. */
const answer = (pieces: Uint8Array[], init?: ResponseInit) =>
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => {
      const body = new ReadableStream({
        start(controller) {
          for (const piece of pieces) controller.enqueue(piece)
          controller.close()
        },
      })
      return new Response(body, init)
    }),
  )

const read = async () => {
  const lines: LogLine[] = []
  const show = (more: LogLine[]) => void lines.push(...more)
  await readLog('dep_1', new AbortController().signal, show, 'http://podnest.test/api/v1')
  return lines.map(({ text }) => text)
}

afterEach(() => vi.unstubAllGlobals())

test('reads the lines, however the answer is cut into pieces', async () => {
  const bytes = new TextEncoder().encode(event('Zürich ✓') + event('done'))
  answer([...bytes].map((byte) => Uint8Array.of(byte)))
  expect(await read()).toEqual(['Zürich ✓', 'done'])
})

test('skips signs of life and other events, and accepts other line ends', async () => {
  const text = `: still here\n\nevent: ping\ndata: {}\n\nid: 7\r\ndata:${JSON.stringify(line('a'))}\r\n\r\n`
  answer([new TextEncoder().encode(text)])
  expect(await read()).toEqual(['a'])
})

test('a line that was cut off at the end is not shown', async () => {
  answer([new TextEncoder().encode(event('whole') + 'data: {"text":"ha')])
  expect(await read()).toEqual(['whole'])
})

test('a refused log keeps the code and message of the API', async () => {
  const body = '{"error":{"code":"not_built_yet","message":"Planned.","field":null}}'
  answer([new TextEncoder().encode(body)], { status: 501 })
  const error = await read().catch((caught: unknown) => caught)
  expect(codeOf(error)).toBe('not_built_yet')
})

test('a lost connection is told apart from the end of the log', async () => {
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => Promise.reject(new TypeError('network'))),
  )
  const error = await read().catch((caught: unknown) => caught)
  expect(codeOf(error)).toBe('unreachable')
})

test('a connection lost in the middle keeps the lines so far', async () => {
  const lines: LogLine[] = []
  let asked = 0
  const body = new ReadableStream(
    {
      pull(controller) {
        asked += 1
        if (asked > 1) controller.error(new TypeError('network'))
        else controller.enqueue(new TextEncoder().encode(event('first')))
      },
    },
    { highWaterMark: 0 },
  )
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(body)),
  )
  const show = (more: LogLine[]) => void lines.push(...more)
  const signal = new AbortController().signal
  const error = await readLog('dep_1', signal, show, 'http://podnest.test/api/v1').catch(
    (caught: unknown) => caught,
  )
  expect(codeOf(error)).toBe('unreachable')
  expect(lines.map(({ text }) => text)).toEqual(['first'])
})
