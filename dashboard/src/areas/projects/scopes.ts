import type { EditEnvVar, EnvVar, FromStore, ScopeType } from '../../api/schema'

/** The later ones are closer to the app and win. */
const ORDER: ScopeType[] = ['team', 'project', 'environment', 'service']

/** Whether a closer env var with the same name counts instead of this one. */
export const isReplaced = (item: EnvVar, all: EnvVar[]) =>
  all.some(
    (other) =>
      other.name === item.name && ORDER.indexOf(other.scope_type) > ORDER.indexOf(item.scope_type),
  )

type Wanted = { build_time: boolean } & ({ value: string } | { store: FromStore })

/** The request for what is different, or nothing. An empty value keeps a saved secret as it is. */
export function changeOf(item: EnvVar, wanted: Wanted): EditEnvVar | undefined {
  const edit: EditEnvVar = {
    ...whatIsNew(item, wanted),
    ...(wanted.build_time !== item.build_time && {
      build_time: wanted.build_time,
    }),
  }
  return Object.keys(edit).length > 0 ? edit : undefined
}

function whatIsNew(item: EnvVar, wanted: Wanted): EditEnvVar {
  const { store: saved } = item
  if ('store' in wanted) {
    const { store } = wanted
    const same = saved?.connection_id === store.connection_id && saved.path === store.path
    return same ? {} : { store }
  }
  const { value } = wanted
  if (saved ?? item.database) return { value }
  // As it is, because spaces and line breaks can belong to a value.
  const other = item.secret ? value !== '' : value !== item.value
  return other ? { value } : {}
}
