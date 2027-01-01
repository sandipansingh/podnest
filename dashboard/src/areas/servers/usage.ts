import type { ServerUsage } from '../../api/schema'
import { bytes, cores } from '../usage/usage'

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

/** Such as `Swap: 1.2 GB of 2 GB`. A server that lives from its swap is slow. */
export function swapOf({ swap_bytes: used, swap_total_bytes: total }: ServerUsage) {
  return total ? `Swap: ${bytes(used ?? 0)} of ${bytes(total)}` : undefined
}
