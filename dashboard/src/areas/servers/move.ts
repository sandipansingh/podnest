import type { Place } from '../../api/access'
import type { Project, Server, Service } from '../../api/schema'

/** Where a service of this team could go. */
export const targetsFor = (servers: Server[], server_id: string, team_id: string) =>
  servers.filter((one) => one.id !== server_id && (!one.team_id || one.team_id === team_id))

/** Podnest's own server is `ok` until it was looked at for the first time. */
export const canTake = ({ status }: Server) => status === 'online' || status === 'ok'

/** Podnest's own server is called "This server", which reads oddly inside a sentence. */
export const inSentence = (name: string) => (name === 'This server' ? 'this server' : name)

/** What a move needs, as `services.move` on the server asks it. */
export const rightsFor = ({ kind }: Pick<Service, 'kind'>) =>
  kind === 'database' ? ['services.update', 'databases.update'] : ['services.update']

export type ProjectHere = { project: Project; services: Service[] }

/**
 * The services that belong to a server and that this person may move, by project. Copies of apps of
 * other servers are left out, because those go with their app.
 */
export function movableFrom(
  server_id: string,
  services: Service[],
  projects: Project[],
  can: (permission: string, place: Place) => boolean,
): ProjectHere[] {
  return projects.flatMap((project) => {
    const mine = services.filter(({ server_id: on, project_id, environment_id, kind }) => {
      const place = { team_id: project.team_id, project_id, environment_id }
      const here = on === server_id && project_id === project.id
      return here && rightsFor({ kind }).every((right) => can(right, place))
    })
    return mine.length > 0 ? [{ project, services: mine }] : []
  })
}

/** Databases go first, so that an app finds its database when it is tried on the new server. */
export const databasesFirst = (services: Service[]) =>
  services.toSorted((a, b) => Number(b.kind === 'database') - Number(a.kind === 'database'))
