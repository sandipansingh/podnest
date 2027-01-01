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
  /** The units of its axis, the smallest first. */
  units: readonly Unit[]
}

type Unit = { size: number; name: string }

const CORES = [{ size: 1000, name: 'cores' }]
const SIZES = [
  { size: 1024 ** 2, name: 'MB' },
  { size: 1024 ** 3, name: 'GB' },
]
const SPEEDS = [
  { size: 1024, name: 'KB/s' },
  { size: 1024 ** 2, name: 'MB/s' },
]

const speed = (read: (step: UsageStep) => number) => {
  const count = (step: UsageStep, seconds: number) => read(step) / seconds
  return { count, highest: count, word: perSecond, units: SPEEDS }
}

export const KINDS: Record<Kind, Reader> = {
  cpu: {
    title: 'CPU',
    count: (one) => one.cpu_milli,
    highest: (one) => one.cpu_highest_milli,
    total: (one) => one.cpu_total_milli,
    word: cores,
    units: CORES,
  },
  memory: {
    title: 'Memory',
    count: (one) => one.memory_bytes,
    highest: (one) => one.memory_highest_bytes,
    total: (one) => one.memory_total_bytes,
    word: bytes,
    units: SIZES,
  },
  disk: {
    title: 'Disk',
    count: (one) => one.disk_bytes,
    highest: (one) => one.disk_bytes,
    total: (one) => one.disk_total_bytes,
    word: bytes,
    units: SIZES,
  },
  received: { title: 'Received', ...speed((one) => one.net_in_bytes) },
  sent: { title: 'Sent', ...speed((one) => one.net_out_bytes) },
}

/** The line of a chart, oldest first. */
export function lineOf({ items, from, to, step_ms }: UsageHistory, kind: Kind): Point[] {
  const { count, highest } = KINDS[kind]
  return items.map((one) => {
    // The first and the last step are not whole.
    const long = Math.min(one.at + step_ms, to) - Math.max(one.at, from)
    const seconds = Math.max(60_000, long) / 1000
    return { at: one.at, count: count(one, seconds), highest: highest(one, seconds) }
  })
}

const LATE = 2 * 60_000

/** From when to when a chart goes: since it is measured, and until now if that has stopped. */
export function spanOf({ items, to, step_ms }: UsageHistory): { start: number; end: number } {
  const [first, last] = [items[0]?.at ?? to, items.at(-1)?.at ?? to]
  const end = to - last > step_ms + LATE ? to : last
  // One or two points alone are a short line at the end, not a wide one that says nothing.
  return { start: Math.min(first, end - 10 * step_ms), end }
}

export type Axis = {
  ticks: { count: number; name: string }[]
  top: number
  /** What there is at most, if the axis knows it. */
  limit: number | undefined
}

/** Round numbers from 0 up to the limit, or a little above the line if there is none. */
export function axisOf(history: UsageHistory, kind: Kind, limit?: number): Axis {
  const { total, units } = KINDS[kind]
  const newest = history.items.at(-1)
  const most = limit || (newest && total?.(newest)) || undefined
  const highest = Math.max(0, ...lineOf(history, kind).map(({ count }) => count))
  // A limit can be younger than the line, and then the line goes above it.
  const ends = most !== undefined && highest <= most
  const wanted = ends ? most : highest
  const unit = units.findLast(({ size }) => wanted > 0.8 * size) ?? units[0]
  if (!unit) throw new Error('an axis needs a unit')
  const { size, name } = unit
  const half = wanted / size / 2
  const step = ends ? roundDown(half) : roundUp(Math.max(half, 0.01))
  const top = ends ? most : 2 * step * size
  const counts = ends
    ? // One that is too close to the limit would be written over it.
      [...[0, 1, 2, 3, 4].map((at) => at * step * size).filter((at) => at < 0.85 * top), top]
    : [0, step * size, top]
  const ticks = counts.map((count) => ({ count, name: `${short(count / size)} ${name}` }))
  return { ticks, top, limit: most }
}

const ROUND = [1, 2, 3, 4, 5, 10]
const tens = (count: number) => 10 ** Math.floor(Math.log10(count) + 1e-9)
const clean = (count: number) => Number(count.toPrecision(3))
const roundUp = (count: number) =>
  clean((ROUND.find((one) => one * tens(count) >= count * (1 - 1e-9)) ?? 10) * tens(count))
const roundDown = (count: number) =>
  clean(([1, 2, 5].findLast((one) => one * tens(count) <= count * (1 + 1e-9)) ?? 1) * tens(count))
const short = (count: number) =>
  count < 0.1 ? clean(count) : Math.round(count * (count < 10 ? 10 : 1)) / (count < 10 ? 10 : 1)

/** Whether nothing was measured at a time that is so far from the nearest point. */
export const isGap = (away: number, step_ms: number) => away > (step_ms + LATE) / 2

/** A time without a measurement is a gap, not a line. */
export function piecesOf(points: Point[], step_ms: number): Point[][] {
  const pieces: Point[][] = []
  for (const point of points) {
    const last = pieces.at(-1)
    const before = last?.at(-1)
    // A minute or two can be late.
    if (last && before && point.at - before.at <= step_ms + LATE) last.push(point)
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

/** What was measured in the last minutes, as words. `undefined` if it is older. */
export function latest(history: UsageHistory | undefined, kind: Kind): string | undefined {
  const last = history && lineOf(history, kind).at(-1)
  if (!last || history.to - last.at > history.step_ms + LATE) return undefined
  return KINDS[kind].word(last.count)
}
