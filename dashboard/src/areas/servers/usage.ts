import type { ServerUsage } from '../../api/schema'

export type Kind = 'cpu' | 'memory' | 'disk'

type Reader = {
  title: string
  used: (one: ServerUsage) => number
  /** What the server has. Older samples do not say it. */
  total: (one: ServerUsage) => number | undefined
  word: (count: number) => string
}

export const KINDS: Record<Kind, Reader> = {
  cpu: {
    title: 'CPU',
    used: (one) => one.cpu_milli,
    total: (one) => one.cpu_total_milli ?? undefined,
    word: cores,
  },
  memory: {
    title: 'Memory',
    used: (one) => one.memory_bytes,
    total: (one) => one.memory_total_bytes ?? undefined,
    word: bytes,
  },
  disk: {
    title: 'Disk',
    used: (one) => one.disk_bytes,
    total: (one) => one.disk_total_bytes ?? undefined,
    word: bytes,
  },
}

export type Amount = {
  /** Such as `4.6 GB`. */
  used: string
  /** Such as `8 GB`. */
  total: string | undefined
  /** From 0 to 1. */
  part: number | undefined
}

/** How much of one thing is used, in words and as a part of what the server has. */
export function amountOf(sample: ServerUsage, kind: Kind): Amount {
  const { used, total, word } = KINDS[kind]
  const [count, all] = [used(sample), total(sample)]
  return {
    used: word(count),
    total: all ? word(all) : undefined,
    part: all ? Math.min(1, Math.max(0, count / all)) : undefined,
  }
}

/** The same limit as the alert that a disk is almost full. */
export const isFull = (kind: Kind, part: number | undefined) =>
  kind === 'disk' && part !== undefined && part >= 0.8

/** Such as `4 cores, 8 GB`, if the sample says it. */
export function sizeOf(sample: ServerUsage): string | undefined {
  const { cpu_total_milli: cpu, memory_total_bytes: memory } = sample
  return cpu && memory ? `${cores(cpu)}, ${bytes(memory)}` : undefined
}

/** An old number says nothing about now, such as after measuring was switched off. */
export const isFresh = (sample: ServerUsage, now: number) => now - sample.at < 5 * 60_000

export const percent = (part: number) => `${Math.round(part * 100)}%`

export type Point = { at: number; count: number }

/** The line of a chart, oldest first, and the number at its top. */
export function lineOf(samples: ServerUsage[], kind: Kind): { points: Point[]; top: number } {
  const { used, total } = KINDS[kind]
  const points = samples.map((one) => ({ at: one.at, count: used(one) })).toReversed()
  const all = samples[0] && total(samples[0])
  // Without what the server has, the line gets a little air above it.
  return { points, top: all ?? Math.max(1, ...points.map(({ count }) => count)) * 1.2 }
}

/** Minutes without a sample are a gap, not a line. */
export function piecesOf(points: Point[]): Point[][] {
  const pieces: Point[][] = []
  for (const point of points) {
    const last = pieces.at(-1)
    const before = last?.at(-1)
    if (last && before && point.at - before.at <= 3 * 60_000) last.push(point)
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
