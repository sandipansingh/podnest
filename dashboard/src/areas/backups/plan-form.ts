import type { BackupPlan, EditBackupPlan } from '../../api/schema'

const KEEPS = ['keep_count', 'keep_days', 'keep_daily', 'keep_weekly', 'keep_monthly'] as const

type Keeps = Record<(typeof KEEPS)[number], number | null>

export type PlanForm = Keeps & {
  store_id: string
  schedule: string
  time_zone: string
  /** What is typed, or nothing if the saved address stays. */
  call_url?: string | undefined
}

/** The newest ones, or one from each of some days, weeks and months. */
export type Way = 'newest' | 'time'

/** What is typed into the fields. Those of the other way keep their text, but are not sent. */
export type Numbers = Record<'count' | 'days' | 'daily' | 'weekly' | 'monthly', string>

export const limit = (text: string) => (text.trim() ? Number(text) : null)

export const wayOf = (plan?: BackupPlan): Way =>
  plan?.keep_daily || plan?.keep_weekly || plan?.keep_monthly ? 'time' : 'newest'

export function keepsOf(way: Way, { count, days, daily, weekly, monthly }: Numbers): Keeps {
  const only = (own: Way, text: string) => (way === own ? limit(text) : null)
  return {
    keep_count: only('newest', count),
    keep_days: only('newest', days),
    keep_daily: only('time', daily),
    keep_weekly: only('time', weekly),
    keep_monthly: only('time', monthly),
  }
}

/** Only what changed. `0` takes a limit away. */
export function planChanges(plan: BackupPlan, form: PlanForm): EditBackupPlan {
  const changes: EditBackupPlan = {}
  if (form.store_id !== plan.store_id) changes.store_id = form.store_id
  if (form.schedule !== plan.schedule) changes.schedule = form.schedule
  if (form.time_zone !== plan.time_zone) changes.time_zone = form.time_zone
  if (form.call_url !== undefined) changes.call_url = form.call_url
  for (const key of KEEPS) {
    if (form[key] !== (plan[key] ?? null)) changes[key] = form[key] ?? 0
  }
  return changes
}

/** Whether a change can delete backups. The server then says which ones, before it is saved. */
export const mayLose = (changes: EditBackupPlan) =>
  changes.time_zone !== undefined || KEEPS.some((key) => changes[key] !== undefined)
