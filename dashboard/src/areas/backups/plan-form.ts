import type { BackupPlan, EditBackupPlan } from '../../api/schema'

export type PlanForm = {
  store_id: string
  schedule: string
  time_zone: string
  keep_count: number | null
  keep_days: number | null
}

export const limit = (text: string) => (text.trim() ? Number(text) : null)

/** Only what changed. `0` takes a limit away. */
export function planChanges(plan: BackupPlan, form: PlanForm): EditBackupPlan {
  const changes: EditBackupPlan = {}
  if (form.store_id !== plan.store_id) changes.store_id = form.store_id
  if (form.schedule !== plan.schedule) changes.schedule = form.schedule
  if (form.time_zone !== plan.time_zone) changes.time_zone = form.time_zone
  if (form.keep_count !== (plan.keep_count ?? null)) changes.keep_count = form.keep_count ?? 0
  if (form.keep_days !== (plan.keep_days ?? null)) changes.keep_days = form.keep_days ?? 0
  return changes
}
