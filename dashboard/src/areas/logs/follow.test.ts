import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { ApiError } from '../../api/client'
import type { LogLine } from '../../api/schema'
import { follow, type Connection, type Open } from './follow'

beforeEach(() => vi.useFakeTimers())
afterEach(() => vi.useRealTimers())

const event = (n: number) =>
  `id: ${n}\ndata: {"at_ms":${n},"source":"shop","stream":"out","text":"\\u001b[1mline ${n}"}\n\n`
const end = 'event: end\ndata: {}\n\n'

/** Each answer is sent for one connection. An open one stays open. */
function start(answers: (string | { open: string } | Error)[]) {
  const asked: (string | undefined)[] = []
  const open: Open = async ({ lastId, signal }) => {
    asked.push(lastId)
    const answer = answers.shift()
    if (answer === undefined) throw new Error('asked too often')
    if (answer instanceof Error) throw answer
    const text = typeof answer === 'string' ? answer : answer.open
    return new ReadableStream({
      start(to) {
        to.enqueue(new TextEncoder().encode(text))
        if (typeof answer === 'string') to.close()
        else signal.addEventListener('abort', () => to.error(signal.reason))
      },
    })
  }
  const lines: LogLine[] = []
  const states: Connection['state'][] = []
  let last: Connection | undefined
  let again = 0
  const stop = follow(open, {
    add: (some) => lines.push(...some),
    connectedAgain: () => (again += 1),
    change: (now) => {
      last = now
      states.push(now.state)
    },
  })
  return { asked, lines, states, stop, last: () => last, again: () => again }
}

test('gives cleaned lines until the log ends, and then stops', async () => {
  const log = start([event(1) + event(2) + end])
  await vi.advanceTimersByTimeAsync(60_000)
  expect(log.lines.map((line) => line.text)).toEqual(['line 1', 'line 2'])
  expect(log.states).toEqual(['connecting', 'live', 'ended'])
  expect(log.asked).toHaveLength(1)
})

test('a lost connection goes on after the last line', async () => {
  const log = start([event(1) + event(2), { open: event(3) }])
  await vi.advanceTimersByTimeAsync(60_000)
  expect(log.asked).toEqual([undefined, '2'])
  expect(log.lines).toHaveLength(3)
  expect(log.states).toEqual(['connecting', 'live', 'lost', 'live'])
  expect(log.again()).toBe(1)
  log.stop()
})

test('tries again more slowly while the server is away', async () => {
  const away = () => new ApiError('unreachable', 'Podnest does not answer.')
  const log = start([away(), away(), away(), away(), away(), away(), away(), { open: event(1) }])
  await vi.advanceTimersByTimeAsync(5_000)
  expect(log.asked.length).toBeLessThan(5)
  await vi.advanceTimersByTimeAsync(120_000)
  expect(log.last()?.state).toBe('live')
  log.stop()
})

test('a connection that closes at once is not asked for without a break', async () => {
  const log = start(Array.from({ length: 50 }, () => ''))
  await vi.advanceTimersByTimeAsync(10_000)
  expect(log.asked.length).toBeLessThan(8)
  log.stop()
})

test('a refusal is final and says why', async () => {
  const log = start([new ApiError('forbidden', 'You need the permission logs.read.')])
  await vi.advanceTimersByTimeAsync(60_000)
  expect(log.last()).toMatchObject({ state: 'refused', error: { code: 'forbidden' } })
  expect(log.asked).toHaveLength(1)
})

test('an error inside Podnest is tried again only if the log worked before', async () => {
  const broken = () => new ApiError('internal', 'Something went wrong.')
  const first = start([broken()])
  await vi.advanceTimersByTimeAsync(60_000)
  expect(first.last()?.state).toBe('refused')
  const later = start([event(1), broken(), { open: event(2) }])
  await vi.advanceTimersByTimeAsync(60_000)
  expect(later.last()?.state).toBe('live')
  later.stop()
})

test('one broken event does not end the log', async () => {
  const log = start([`data: {not json\n\ndata: null\n\ndata: {"text":5}\n\n${event(1)}${end}`])
  await vi.advanceTimersByTimeAsync(1_000)
  expect(log.lines).toHaveLength(1)
  expect(log.last()?.state).toBe('ended')
})

test('after stopping, nothing is said or asked any more', async () => {
  const log = start([{ open: event(1) }])
  await vi.advanceTimersByTimeAsync(1_000)
  const states = log.states.length
  log.stop()
  await vi.advanceTimersByTimeAsync(60_000)
  expect(log.states).toHaveLength(states)
  expect(log.asked).toHaveLength(1)
})
