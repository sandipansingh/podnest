import { expect, test } from 'vitest'
import { readEvents, type LiveEvent } from './events'

const bytes = new TextEncoder()

/** Sends the text in pieces of `size` bytes. */
async function read(text: string, size = 1_000) {
  const all = bytes.encode(text)
  const body = new ReadableStream<Uint8Array<ArrayBuffer>>({
    start(to) {
      for (let at = 0; at < all.length; at += size) to.enqueue(all.slice(at, at + size))
      to.close()
    },
  })
  const events: LiveEvent[] = []
  for await (const some of readEvents(body)) events.push(...some)
  return events
}

test('reads events with their id and name', async () => {
  expect(await read('id: 7\ndata: {"a":1}\n\n: still here\n\nevent: end\ndata: {}\n\n')).toEqual([
    { id: '7', name: 'message', data: '{"a":1}' },
    { id: '7', name: 'end', data: '{}' },
  ])
})

test('it does not matter where the network cuts the text', async () => {
  const text = 'id: 1\r\ndata: grüße 🎉\r\n\r\ndata:two\r\ndata: lines\r\n\r\n'
  const whole = await read(text)
  expect(whole.map((event) => event.data)).toEqual(['grüße 🎉', 'two\nlines'])
  for (const size of [1, 2, 3, 5]) expect(await read(text, size)).toEqual(whole)
})

test('an event that is cut off is left out', async () => {
  expect(await read('data: one\n\ndata: tw')).toHaveLength(1)
})
