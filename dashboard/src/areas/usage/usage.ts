import type { UsageHistory, UsageStep } from '../../api/schema'

/** How far back a chart goes. */
export const TIMES = [
  { hours: 1, title: 'Hour' },
  { hours: 24, title: 'Day' },
  { hours: 168, title: 'Week' },
  { hours: 720, title: 'Month' },
] as const

export type Hours = (typeof TIMES)[number]['hours']

export type Kind = 'cpu' | 'memory' | 'disk' | 'received' | 'sent'

export type Point = {
  at: number
  /** What the line shows, on average. */
  count: number
  /** In the busiest minute. */
  highest: number
}

type Reader = {
  title: string
  count: (step: UsageStep, seconds: number) => number
  highest: (step: UsageStep, seconds: number) => number
  /** What a server has. A service does not say it. */
  total?: (step: UsageStep) => number | null | undefined
  word: (count: number) => string
}

const speed = (read: (step: UsageStep) => number) => {
  const count = (step: UsageStep, seconds: number) => read(step) / seconds
  return { count, highest: count, word: perSecond }
}

export const KINDS: Record<Kind, Reader> = {
  cpu: {
    title: 'CPU',
    count: (one) => one.cpu_milli,
    highest: (one) => one.cpu_highest_milli,
    total: (one) => one.cpu_total_milli,
    word: cores,
  },
  memory: {
    title: 'Memory',
    count: (one) => one.memory_bytes,
    highest: (one) => one.memory_highest_bytes,
    total: (one) => one.memory_total_bytes,
    word: bytes,
  },
  disk: {
    title: 'Disk',
    count: (one) => one.disk_bytes,
    highest: (one) => one.disk_bytes,
    total: (one) => one.disk_total_bytes,
    word: bytes,
  },
  received: { title: 'Received', ...speed((one) => one.net_in_bytes) },
  sent: { title: 'Sent', ...speed((one) => one.net_out_bytes) },
}

/** The line of a chart, oldest first, and the number at its top. */
export function lineOf(
  { items, from, to, step_ms }: UsageHistory,
  kind: Kind,
): { points: Point[]; top: number } {
  const { count, highest, total } = KINDS[kind]
  const points = items.map((one) => {
    // The first and the last step are not whole.
    const long = Math.min(one.at + step_ms, to) - Math.max(one.at, from)
    const seconds = Math.max(60_000, long) / 1000
    return { at: one.at, count: count(one, seconds), highest: highest(one, seconds) }
  })
  const newest = items.at(-1)
  const all = newest && total?.(newest)
  // Without what there is at most, the line gets a little air above it.
  return { points, top: all || Math.max(1, ...points.map((point) => point.count)) * 1.2 }
}

/** A time without a measurement is a gap, not a line. */
export function piecesOf(points: Point[], step_ms: number): Point[][] {
  const pieces: Point[][] = []
  for (const point of points) {
    const last = pieces.at(-1)
    const before = last?.at(-1)
    // A minute or two can be late.
    if (last && before && point.at - before.at <= step_ms + 2 * 60_000) last.push(point)
    else pieces.push([point])
  }
  return pieces
}

/** Such as `0.35 cores`. The API counts in thousandths of a core. */
export function cores(milli: number): string {
  const count = Math.round(milli / 10) / 100
  return `${count} ${count === 1 ? 'core' : 'cores'}`
}

/** Such as `3.4 GB`, in steps of 1024 like the size of a server. */
export function bytes(count: number): string {
  const megabytes = count / 1024 ** 2
  if (megabytes < 1000) return `${Math.round(megabytes)} MB`
  const gigabytes = megabytes / 1024
  return `${gigabytes < 10 ? Math.round(gigabytes * 10) / 10 : Math.round(gigabytes)} GB`
}

/** Such as `12 KB/s`. */
export function perSecond(count: number): string {
  const kilobytes = count / 1024
  if (kilobytes < 1000) {
    return `${kilobytes < 10 ? Math.round(kilobytes * 10) / 10 : Math.round(kilobytes)} KB/s`
  }
  return `${Math.round((kilobytes / 1024) * 10) / 10} MB/s`
}
