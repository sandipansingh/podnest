import { useQuery, useQueryClient } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import type {
  DatabaseOverview,
  DatabaseState,
  EngineChoice,
  Environment,
  Project,
  Service,
} from '../../api/schema'
import { offerUndo } from '../../ui/changes'
import { readAll } from '../projects/data'

export type State = DatabaseState
export type Engine = EngineChoice
export type Database = Service & { database: DatabaseOverview }

const limit = 100

/** SQLite is a file and not a server. For lists that do not have `is_file`. */
export const isFile = (engine: string) => engine === 'sqlite'

/** While something starts, a person waits for it. */
const pace = (states: State[]) =>
  states.some((state) => ['starting', 'downloading', 'updating'].includes(state)) ? 2_000 : 15_000

export const useDatabases = () =>
  useQuery({
    queryKey: ['get', '/services', 'databases'],
    queryFn: async () => {
      const services = await readAll(async (after) => {
        const { data } = await client.GET('/services', { params: { query: { limit, after } } })
        return data!
      })
      return services.filter((service) => service.kind === 'database') as Database[]
    },
    refetchInterval: ({ state }) => pace((state.data ?? []).map((one) => one.database.state)),
  })

/** The apps that can have the file of a database: next to it, on the same server. */
export const useApps = ({ environment_id, server_id }: Database) =>
  useQuery({
    queryKey: ['get', '/services', 'beside', environment_id, server_id],
    queryFn: async () => {
      const services = await readAll(async (after) => {
        const { data } = await client.GET('/services', {
          params: { query: { environment_id, limit, after } },
        })
        return data!
      })
      return services.filter((one) => one.kind === 'app' && one.server_id === server_id)
    },
  })

export const useDatabase = (id: string, enabled = true) =>
  api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id } } },
    {
      enabled,
      select: (service) => service as Database,
      refetchInterval: ({ state }) =>
        pace(state.data ? [(state.data as Database).database.state] : []),
    },
  )

export const useConnection = (id: string, enabled = true) =>
  api.useQuery('get', '/databases/{id}/connection', { params: { path: { id } } }, { enabled })

/** Asked again when an update has just ended. */
export const useVersions = ({ id, database }: Database) =>
  api.useQuery(
    'get',
    '/databases/{id}/versions',
    { params: { path: { id } } },
    {
      refetchInterval: ({ state }) =>
        state.data && state.data.version !== database.version ? 1_000 : false,
    },
  )

export type Place = { project: Project; environment: Environment }

/** Every environment with its project, by project name. */
export const usePlaces = () =>
  useQuery({
    queryKey: ['get', '/environments', 'places'],
    queryFn: async () => {
      const [projects, environments] = await Promise.all([
        readAll(async (after) => {
          const { data } = await client.GET('/projects', { params: { query: { limit, after } } })
          return data!
        }),
        readAll(async (after) => {
          const { data } = await client.GET('/environments', {
            params: { query: { limit, after } },
          })
          return data!
        }),
      ])
      return placesOf(projects, environments)
    },
  })

export function placesOf(projects: Project[], environments: Environment[]): Place[] {
  return projects
    .toSorted((a, b) => a.name.localeCompare(b.name))
    .flatMap((project) =>
      environments
        .filter((environment) => environment.project_id === project.id)
        .map((environment) => ({ project, environment })),
    )
}

export const nameOf = ({ project, environment }: Place) => `${project.name} / ${environment.name}`

/** Where a permission has to count. */
export const targetOf = ({ project, environment }: Place) => ({
  team_id: project.team_id,
  project_id: project.id,
  environment_id: environment.id,
})

/** After a change: reads everything about databases again, and offers to take the change back. */
export function useChanged() {
  const queries = useQueryClient()
  return async (message: string, answer: object) => {
    offerUndo(message, answer)
    await Promise.all(
      ['/services', '/services/{id}', '/databases/{id}/connection', '/databases/{id}/versions'].map(
        (path) => queries.invalidateQueries({ queryKey: ['get', path] }),
      ),
    )
  }
}

/** Every kind of database that this install can run. */
export const useEngines = () =>
  api.useQuery(
    'get',
    '/databases/engines',
    {},
    {
      select: ({ items }) => items.toSorted((a, b) => a.name.localeCompare(b.name)),
      // It only changes with an update of Podnest.
      staleTime: Number.POSITIVE_INFINITY,
    },
  )
