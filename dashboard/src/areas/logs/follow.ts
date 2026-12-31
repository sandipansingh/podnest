import { codeOf } from '../../api/client'
import type { LogLine } from '../../api/schema'
import { clean } from './clean'
import { readEvents } from './events'

export type Connection =
  { state: 'connecting' | 'live' | 'lost' | 'ended' } | { state: 'refused'; error: unknown }

export type Open = (from: {
  /** The last event that arrived. The server goes on after it. */
  lastId: string | undefined
  signal: AbortSignal
}) => Promise<ReadableStream<Uint8Array<ArrayBuffer>>>

type Listener = {
  add: (lines: LogLine[]) => void
  connectedAgain: () => void
  change: (connection: Connection) => void
}

const LONGEST_WAIT_MS = 30_000

/** Reads a live log until it ends, and connects again when the connection is lost. */
export function follow(open: Open, listener: Listener) {
  const stop = new AbortController()
  void run(open, listener, stop.signal)
  return () => stop.abort()
}

async function run(open: Open, { add, connectedAgain, change }: Listener, signal: AbortSignal) {
  let lastId: string | undefined
  let worked = false
  let wait = 1_000
  change({ state: 'connecting' })
  while (!signal.aborted) {
    try {
      const body = await open({ lastId, signal })
      if (signal.aborted) return void body.cancel().catch(() => undefined)
      if (worked) connectedAgain()
      worked = true
      change({ state: 'live' })
      for await (const events of readEvents(body)) {
        if (signal.aborted) return
        const lines: LogLine[] = []
        let ended = false
        for (const event of events) {
          lastId = event.id ?? lastId
          if (event.name === 'end') ended = true
          else if (event.name === 'message') lines.push(...read(event.data))
        }
        if (lines.length > 0) {
          add(lines)
          wait = 1_000
        }
        if (ended) return change({ state: 'ended' })
      }
    } catch (error) {
      if (signal.aborted) return
      if (isFinal(error, worked)) return change({ state: 'refused', error })
    }
    if (signal.aborted) return
    change({ state: 'lost' })
    await pause(wait, signal)
    wait = Math.min(wait * 2, LONGEST_WAIT_MS)
  }
}

/** Whether asking again would give the same answer. */
function isFinal(error: unknown, worked: boolean) {
  const code = codeOf(error)
  if (code === undefined || code === 'unreachable' || code === 'too_many') return false
  // The part of Podnest that has the logs may just be restarting.
  return !(worked && code === 'internal')
}

/** The line of an event, or nothing if it is not one. */
function read(data: string): LogLine[] {
  try {
    const line: Partial<LogLine> | null = JSON.parse(data)
    if (typeof line?.text !== 'string' || typeof line.at_ms !== 'number') return []
    const { at_ms, source = '', stream = 'out' } = line
    return [{ at_ms, source: clean(source), stream, text: clean(line.text) }]
  } catch {
    return []
  }
}

function pause(ms: number, signal: AbortSignal) {
  return new Promise<void>((done) => {
    const timer = setTimeout(done, ms)
    signal.addEventListener('abort', () => {
      clearTimeout(timer)
      done()
    })
  })
}
