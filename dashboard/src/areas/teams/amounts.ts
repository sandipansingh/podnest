import type { Limit } from '../../api/schema'

/** What a limit can hold today. Disk space is planned. */
export type Amounts = Pick<Limit, 'cpu_milli' | 'memory_mb' | 'services_max'>

/** Reads the form, where the processor is in cores. Empty means no limit. */
export function readAmounts(form: FormData): Amounts {
  const read = (name: string, times = 1) => {
    const text = String(form.get(name) ?? '').trim()
    return text === '' ? null : Math.round(Number(text) * times)
  }
  return {
    cpu_milli: read('cpu_milli', 1000),
    memory_mb: read('memory_mb'),
    services_max: read('services_max'),
  }
}

export function changedAmounts(old: Amounts, next: Amounts): Partial<Amounts> {
  const names = ['cpu_milli', 'memory_mb', 'services_max'] as const
  const changed = names.filter((name) => (old[name] ?? null) !== (next[name] ?? null))
  return Object.fromEntries(changed.map((name) => [name, next[name] ?? null]))
}

export function amountsInWords({ cpu_milli, memory_mb, services_max }: Amounts): string[] {
  const words: string[] = []
  if (typeof cpu_milli === 'number') {
    words.push(`${cpu_milli / 1000} processor ${cpu_milli === 1000 ? 'core' : 'cores'}`)
  }
  if (typeof memory_mb === 'number') {
    const whole = memory_mb > 0 && memory_mb % 1024 === 0
    words.push(`${whole ? `${memory_mb / 1024} GB` : `${memory_mb} MB`} memory`)
  }
  if (typeof services_max === 'number') {
    words.push(`${services_max} ${services_max === 1 ? 'service' : 'services'}`)
  }
  return words
}
