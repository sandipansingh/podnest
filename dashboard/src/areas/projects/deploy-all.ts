import type { MapService } from '../../api/schema'
import { warningsOf } from '../copies/plan'

export type Plan = {
  /** The names of those that no visitor sees yet. */
  fresh: string[]
  /** The names of those that are live already. */
  again: string[]
  /** What is left out and why, in the words of the server. */
  notes: string[]
}

/** Reads the answer to a look first (`?plan=true`). */
export function planOf(answer: unknown): Plan {
  const after = (answer as { change?: { after?: Record<string, string[]> } } | undefined)?.change
    ?.after
  return {
    fresh: after?.deploys ?? [],
    again: after?.deploys_again ?? [],
    notes: warningsOf(answer),
  }
}

/** What the button does. If all are live, there is nothing else to deploy. */
export function chosen({ fresh, again }: Plan, withLive: boolean) {
  const all = withLive || fresh.length === 0
  return { count: fresh.length + (all ? again.length : 0), only_not_live: !all }
}

/** Databases and one-click services run without a deploy. One app has its own button. */
export const hasMany = (items: Pick<MapService, 'kind'>[]) =>
  items.filter(({ kind }) => kind === 'app' || kind === 'compose').length > 1
