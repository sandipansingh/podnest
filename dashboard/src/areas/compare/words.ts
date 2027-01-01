import type { Comparison, Difference, Environment, NotCompared } from '../../api/schema'
import { nameOf as shared, valueOf as read } from '../pending-changes/words'

export type Names = { here: string; there: string }

const OWN: Record<string, string> = {
  dockerfile: 'Dockerfile',
  engine: 'Kind of database',
  image: 'Image',
  options: 'Own settings of the database',
  reach: 'Who can open it',
  server_folders: 'Folders of the server',
  template: 'One-click service',
  undo_on_errors: 'Go back if visitors get errors',
  version: 'Version',
  watch_paths: 'Folders that deploy',
}

/** As its form calls it. An env var keeps its own name. */
export function nameOf({ kind, name }: Pick<Difference, 'kind' | 'name'>): string {
  return kind === 'env_var' ? name : (OWN[name] ?? shared({ kind, name }))
}

export const valueOf = ({ kind, name }: Difference, value: unknown) => read({ kind, name }, value)

/** What to say in place of two values. */
export function noteOf({ kind, state }: Difference, { here, there }: Names): string | undefined {
  if (state === 'only_here') return `Only in ${here}`
  if (state === 'only_there') return `Only in ${there}`
  return kind === 'env_var' ? 'Different. Its values are on the page of each app.' : undefined
}

/** Those that hold a secret. It never says whether they are the same. */
export const notCompared = (all: NotCompared[]): string | undefined =>
  all.length === 0
    ? undefined
    : `In both, but not compared, because it can hold a secret: ${all.map(nameOf).join(', ')}.`

type Service = Comparison['services'][number]

/** The services by what there is to say about them. */
export function sorted(services: Service[]) {
  const both = services.filter((one) => one.here_id && one.there_id)
  return {
    onlyHere: services.filter((one) => !one.there_id),
    onlyThere: services.filter((one) => !one.here_id),
    different: both.filter((one) => one.differences.length > 0),
    same: both.filter((one) => one.differences.length === 0),
  }
}

/** Production beside the first other one, until somebody chooses. */
export function pairOf(all: Environment[], here?: string, there?: string) {
  const find = (id?: string) => all.find((one) => one.id === id)
  const first = find(here) ?? all.find(({ kind }) => kind === 'production') ?? all[0]
  const chosen = find(there)
  const second = chosen && chosen.id !== first?.id ? chosen : all.find(({ id }) => id !== first?.id)
  return first && second ? { here: first, there: second } : undefined
}
