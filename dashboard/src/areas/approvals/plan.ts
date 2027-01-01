import type { Plan } from '../../api/schema'
import type { Look } from '../../ui/Status'

export type Preview = { before: unknown; after: unknown; warnings: string[] }

export function previewOf(plan: Plan): Preview {
  const { before, after, warnings } = (plan.preview ?? {}) as Partial<Preview>
  const list = Array.isArray(warnings) ? warnings : []
  return { before, after, warnings: list.map(String) }
}

/** Whether an undo puts an older value of an env var back, which the server never shows. */
export function bringsBackAValue(plan: Plan): boolean {
  if (!plan.undo_of) return false
  if (plan.action === 'env_vars.create') return true
  const { version } = (previewOf(plan).after ?? {}) as { version?: unknown }
  return plan.action === 'env_vars.change' && version === 'new'
}

export const STATES: Record<Plan['state'], { title: string; look: Look }> = {
  waiting: { title: 'Waits for approval', look: 'building' },
  approved: { title: 'Approved', look: 'live' },
  rejected: { title: 'Turned down', look: 'asleep' },
  expired: { title: 'Too old', look: 'asleep' },
  failed: { title: 'Not done', look: 'failed' },
}

const ASKERS: Record<string, string> = {
  api_key: 'An API key',
  mcp: 'An AI',
  person: 'A person',
  system: 'Podnest itself',
}

export const asker = (plan: Plan) => ASKERS[plan.actor_type] ?? plan.actor_type
