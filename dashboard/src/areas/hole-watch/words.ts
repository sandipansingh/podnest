import type { CheckedApp, Watch } from '../../api/schema'
import type { Look } from '../../ui/Status'

type Counts = Pick<CheckedApp, 'critical' | 'high' | 'medium' | 'other' | 'known' | 'problem'>

/** How bad it is, in one label. */
export function stateOf(app: Counts): { look: Look; word: string } {
  if (app.problem) return { look: 'asleep', word: 'Not checked' }
  if (app.critical > 0) return { look: 'failed', word: `${app.critical} critical` }
  if (app.high > 0) return { look: 'building', word: `${app.high} high` }
  if (!app.known) return { look: 'asleep', word: 'Cannot tell' }
  const small = app.medium + app.other
  if (small > 0) return { look: 'asleep', word: `${small} small` }
  return { look: 'live', word: 'None known' }
}

export const allOf = ({ critical, high, medium, other }: Counts) => critical + high + medium + other

/** What a person can do about them. */
export function fixOf(app: Counts & Pick<CheckedApp, 'fixable'>): string {
  const all = allOf(app)
  if (all === 0 || app.problem) return '–'
  return app.fixable === 0 ? 'None yet' : `${app.fixable} of ${all}`
}

const two = (hour: number) => String(hour).padStart(2, '0')
export const HOURS = Array.from({ length: 24 }, (_, hour) => ({ hour, text: `${two(hour)}:00` }))

/** One line about how a server is checked. */
export function describeWatch(watch: Watch): string {
  const what = watch.tell_about === 'high' ? 'critical and high ones' : 'critical ones'
  return `Every day at ${two(watch.hour)}:00 (${watch.time_zone}). Teams hear about ${what}.`
}

export function watchOf(form: FormData): Watch {
  return {
    tell_about: form.get('tell_about') === 'critical' ? 'critical' : 'high',
    hour: Number(form.get('hour')),
    time_zone: String(form.get('time_zone')).trim(),
  }
}
