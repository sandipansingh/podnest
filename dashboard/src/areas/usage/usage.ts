import type { Usage } from '../../api/schema'

export type Row = { name: string; last: string; highest: string }

/** CPU and memory: the last value, and the highest of all. The newest comes first. */
export function rowsOf(samples: Usage[]): Row[] {
  const row = (name: string, value: (one: Usage) => number, word: (n: number) => string) => {
    const all = samples.map(value)
    return { name, last: word(all[0] ?? 0), highest: word(Math.max(0, ...all)) }
  }
  return [
    row('CPU', (one) => one.cpu_milli, cores),
    row(
      'Memory',
      (one) => one.memory_bytes,
      (bytes) => megabytes(bytes / 1024 ** 2),
    ),
  ]
}

/** Such as `0.35 cores`. The API counts in thousandths of a core. */
export function cores(milli: number): string {
  const count = Math.round(milli / 10) / 100
  return `${count} ${count === 1 ? 'core' : 'cores'}`
}

/** Such as `512 MB`, as in the limit of an app. */
export const megabytes = (count: number) => `${Math.round(count)} MB`
