import type { EnvVar, ScopeType } from '../../api/schema'

/** The later ones are closer to the app and win. */
const ORDER: ScopeType[] = ['team', 'project', 'environment', 'service']

/** Whether a closer env var with the same name counts instead of this one. */
export const isReplaced = (item: EnvVar, all: EnvVar[]) =>
  all.some(
    (other) =>
      other.name === item.name && ORDER.indexOf(other.scope_type) > ORDER.indexOf(item.scope_type),
  )
