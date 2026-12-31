import type { Environment, Project, Service } from '../../api/schema'

export type Named = { id: string; name: string }
/** A project with its apps, databases and so on. */
export type Group = Named & { apps: Named[] }

/** What a place of this team can be for. A preview counts as its app, so it is left out. */
export function groupsOf(
  team: string,
  projects: Pick<Project, 'id' | 'name' | 'team_id'>[],
  environments: Pick<Environment, 'id' | 'name' | 'kind'>[],
  services: Pick<Service, 'id' | 'name' | 'project_id' | 'environment_id'>[],
): Group[] {
  const places = new Map(environments.map((one) => [one.id, one]))
  return projects
    .filter(({ team_id }) => team_id === team)
    .map(({ id, name }) => {
      const own = services.filter(
        (one) => one.project_id === id && places.get(one.environment_id)?.kind !== 'preview',
      )
      const apps = own.map((one) => {
        const twin = own.some((other) => other.id !== one.id && other.name === one.name)
        const place = places.get(one.environment_id)?.name
        return { id: one.id, name: twin && place ? `${one.name} (${place})` : one.name }
      })
      return { id, name, apps: apps.toSorted(byName) }
    })
    .toSorted(byName)
}

const byName = (a: Named, b: Named) => a.name.localeCompare(b.name)

/** A project holds all its apps, so they are not named beside it. */
export function tick(only: string[], id: string, on: boolean, groups: Group[]): string[] {
  const inside = groups.find((group) => group.id === id)?.apps.map((app) => app.id) ?? []
  const rest = only.filter((one) => one !== id && !(on && inside.includes(one)))
  return on ? [...rest, id] : rest
}

/** What was deleted, or what the person may not see. It stays until somebody takes it away. */
export function lost(only: string[], groups: Group[]): string[] {
  const known = new Set(groups.flatMap(({ id, apps }) => [id, ...apps.map((app) => app.id)]))
  return only.filter((id) => !known.has(id))
}

export function describeScope(only: string[], groups: Group[]): string {
  if (only.length === 0) return 'The whole team'
  const all = [...groups, ...groups.flatMap(({ apps }) => apps)]
  const names = all.filter(({ id }) => only.includes(id)).map(({ name }) => name)
  const hidden = lost(only, groups).length
  return `Only ${[...names, ...(hidden > 0 ? [`${hidden} that you cannot see`] : [])].join(', ')}`
}
