import type { CronRun, EditCron, NewCron, Service } from '../../api/schema'
import { nounOf } from '../projects/noun'

export type { Cron, CronRun } from '../../api/schema'

/** Whose jobs they are. Both have the same addresses below `crons`. */
export type At = {
  crons: '/services/{id}/crons' | '/servers/{id}/crons'
  id: string
  /** Only for a service. */
  kind?: Service['kind']
}

export const isServer = (at: At) => at.crons === '/servers/{id}/crons'

/** What a person calls the place. */
export const placeOf = (at: At) => (isServer(at) ? 'server' : nounOf({ kind: at.kind ?? 'app' }))

/** What the form holds. */
type Always = Omit<NewCron, 'part'>
export type Filled = Required<{ [Key in keyof Always]: NonNullable<NewCron[Key]> }> & {
  /** The service, only in a Compose project. */
  part?: string | null
}

export const readForm = (form: FormData): Filled => {
  const text = (name: string) => String(form.get(name) ?? '').trim()
  return {
    name: text('name'),
    schedule: text('schedule').replaceAll(/\s+/g, ' '),
    time_zone: text('time_zone'),
    command: text('command'),
    ...(form.has('part') && { part: text('part') }),
    limit_minutes: Number(text('limit_minutes')),
    run_if_missed: form.has('run_if_missed'),
    overlap: form.has('overlap'),
    enabled: form.has('enabled'),
  }
}

/** Only what is different, so that nothing is written over that somebody else changed. */
export function changesOf(old: Filled, filled: Filled): EditCron {
  const changed = Object.entries(filled).filter(
    ([key, value]) => old[key as keyof Filled] !== value,
  )
  return Object.fromEntries(changed)
}

const STATES = {
  waiting: { word: 'Waiting', look: 'bg-asleep-bg text-asleep' },
  running: { word: 'Running', look: 'bg-building-bg text-building' },
  stopping: { word: 'Stopping', look: 'bg-building-bg text-building' },
  done: { word: 'Done', look: 'bg-live-bg text-live' },
  failed: { word: 'Failed', look: 'bg-failed-bg text-failed' },
  skipped: { word: 'Skipped', look: 'bg-asleep-bg text-asleep' },
  stopped: { word: 'Stopped', look: 'bg-asleep-bg text-asleep' },
} satisfies Record<CronRun['state'], { word: string; look: string }>

export const stateOf = (run: CronRun) => STATES[run.state]

/** Whether it is not over yet, and nobody stopped it. */
export const mayStop = ({ state }: CronRun) => state === 'waiting' || state === 'running'

export const isOpen = (run: CronRun) => mayStop(run) || run.state === 'stopping'

export const REASONS = {
  schedule: 'On time',
  missed: 'Late, because Podnest was off',
  manual: 'Started by a person',
} satisfies Record<CronRun['reason'], string>

/** How long it took, such as `2 min 5 s`. */
export function took({
  started_at,
  finished_at,
}: Pick<CronRun, 'started_at' | 'finished_at'>): string | undefined {
  if (started_at == null || finished_at == null) return undefined
  const seconds = Math.max(0, Math.round((finished_at - started_at) / 1000))
  const minutes = Math.floor(seconds / 60)
  return minutes > 0 ? `${minutes} min ${seconds % 60} s` : `${seconds} s`
}

export const time = (at: number, time_zone?: string) =>
  new Date(at).toLocaleString(undefined, {
    dateStyle: 'medium',
    timeStyle: 'short',
    timeZone: time_zone,
  })
