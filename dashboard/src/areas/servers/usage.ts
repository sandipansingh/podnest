import type { ServerUsage } from '../../api/schema'

export type Row = { name: string; last: string; highest: string }

/** CPU, memory and disk: the last value, and the highest of all. The newest comes first. */
export function rowsOf(samples: ServerUsage[]): Row[] {
  const row = (name: string, value: (one: ServerUsage) => number, word: (n: number) => string) => {
    const all = samples.map(value)
    return { name, last: word(all[0] ?? 0), highest: word(Math.max(0, ...all)) }
  }
  return [
    row('CPU', (one) => one.cpu_milli, cores),
    row('Memory', (one) => one.memory_bytes, bytes),
    row('Disk', (one) => one.disk_bytes, bytes),
  ]
}

/** Such as `0.35 cores`. The API counts in thousandths of a core. */
export function cores(milli: number): string {
  const count = Math.round(milli / 10) / 100
  return `${count} ${count === 1 ? 'core' : 'cores'}`
}

/** Such as `3.4 GB`, in steps of 1024 like the size of a server. */
export function bytes(count: number): string {
  const megabytes = count / 1024 ** 2
  return megabytes < 1000
    ? `${Math.round(megabytes)} MB`
    : `${Math.round(megabytes / 102.4) / 10} GB`
}
