import type { EditEnvVar, EnvVar, ScopeType } from '../../api/schema'

/** The later ones are closer to the app and win. */
const ORDER: ScopeType[] = ['team', 'project', 'environment', 'service']

/** Whether a closer env var with the same name counts instead of this one. */
export const isReplaced = (item: EnvVar, all: EnvVar[]) =>
  all.some(
    (other) =>
      other.name === item.name && ORDER.indexOf(other.scope_type) > ORDER.indexOf(item.scope_type),
  )

/** The request for what is different, or nothing. An empty value keeps a secret as it is. */
export function changeOf(
  item: EnvVar,
  { value, build_time }: { value: string; build_time: boolean },
): EditEnvVar | undefined {
  // As it is, because spaces and line breaks can belong to a value.
  const other = item.secret ? value !== '' : value !== item.value
  const edit: EditEnvVar = {
    ...(other && { value }),
    ...(build_time !== item.build_time && { build_time }),
  }
  return Object.keys(edit).length > 0 ? edit : undefined
}
