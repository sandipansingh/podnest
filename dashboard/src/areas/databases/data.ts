import { useQuery, useQueryClient } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import type { Environment, Project, Service } from '../../api/schema'
import { offerUndo } from '../../ui/changes'

export type State = 'starting' | 'running' | 'stopped' | 'failed'

/** Not yet in the API description. */
export type DatabaseInfo = {
  engine: string
  engine_name: string
  version: string
  state: State
  /** Why it does not run, in plain words. */
  problem?: string | null
}

export type Engine = {
  id: string
  name: string
  /** The default first. */
  versions: string[]
  tls: boolean
  least_memory_mb: number
  has_username: boolean
  has_database_name: boolean
  experimental: boolean
}

export type Connection = {
  host: string
  port: number
  username?: string | null
  database_name?: string | null
  /** Empty while it is closed to the internet. */
  public_host?: string | null
  public_port?: number | null
  url_without_password: string
}

export type Database = Service & { database: DatabaseInfo }

type Page<T> = { items: T[]; next?: string | null }

/** Reads a list to its end, because it comes in pages of 100. */
export async function everyPage<T>(read: (after?: string) => Promise<Page<T>>): Promise<T[]> {
  const all: T[] = []
  let after: string | undefined
  do {
    // Each page names the next one.
    // oxlint-disable-next-line no-await-in-loop
    const page = await read(after)
    all.push(...page.items)
    after = page.next ?? undefined
  } while (after)
  return all
}

/** While something starts, a person waits for it. */
const pace = (states: State[]) => (states.includes('starting') ? 2_000 : 15_000)

export const useDatabases = () =>
  useQuery({
    queryKey: ['get', '/services', 'databases'],
    queryFn: async () => {
      const services = await everyPage(async (after) => {
        const { data } = await client.GET('/services', { params: { query: { after } } })
        return data as Page<Service>
      })
      return services.filter((service) => service.kind === 'database') as Database[]
    },
    refetchInterval: ({ state }) => pace((state.data ?? []).map((one) => one.database.state)),
  })

export const useDatabase = (id: string) =>
  api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id } } },
    {
      select: (service) => service as Database,
      refetchInterval: ({ state }) =>
        pace(state.data ? [(state.data as Database).database.state] : []),
    },
  )

export const useConnection = (id: string) =>
  api.useQuery(
    'get',
    '/databases/{id}/connection',
    { params: { path: { id } } },
    { select: (found) => found as unknown as Connection },
  )

export type Place = { project: Project; environment: Environment }

/** Every environment with its project, by project name. */
export const usePlaces = () =>
  useQuery({
    queryKey: ['get', '/environments', 'places'],
    queryFn: async () => {
      const [projects, environments] = await Promise.all([
        everyPage(async (after) => {
          const { data } = await client.GET('/projects', { params: { query: { after } } })
          return data as Page<Project>
        }),
        everyPage(async (after) => {
          const { data } = await client.GET('/environments', { params: { query: { after } } })
          return data as Page<Environment>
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
      ['/services', '/services/{id}', '/databases/{id}/connection'].map((path) =>
        queries.invalidateQueries({ queryKey: ['get', path] }),
      ),
    )
  }
}

/** Every kind of database that this install can run, by name. */
export const useEngines = () =>
  useQuery({
    queryKey: ['get', '/databases/engines'],
    queryFn: async () => {
      const { data } = await client.GET('/databases/engines' as never)
      return (data as unknown as Page<Engine>).items.toSorted((a, b) =>
        a.name.localeCompare(b.name),
      )
    },
    staleTime: Number.POSITIVE_INFINITY,
  })
