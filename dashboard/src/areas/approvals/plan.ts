import type { Plan } from '../../api/schema'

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

export const STATES: Record<Plan['state'], { title: string; color: string }> = {
  waiting: { title: 'Waits for approval', color: 'text-building' },
  approved: { title: 'Approved', color: 'text-live' },
  rejected: { title: 'Turned down', color: 'text-muted' },
  expired: { title: 'Too old', color: 'text-muted' },
  failed: { title: 'Not done, something was in the way', color: 'text-failed' },
}

const ASKERS: Record<string, string> = {
  api_key: 'An API key',
  mcp: 'An AI',
  person: 'A person',
  system: 'Podnest itself',
}

export const asker = (plan: Plan) => ASKERS[plan.actor_type] ?? plan.actor_type
