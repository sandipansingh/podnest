import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useCallback } from 'react'
import { allows } from '../../api/access'
import { api, client } from '../../api/client'

type Part<T> = { items: T[]; next?: string | null }

/** Reads every page of a list. */
export async function readAll<T>(read: (after?: string) => Promise<Part<T>>): Promise<T[]> {
  const all: T[] = []
  let after: string | undefined
  do {
    const part = await read(after)
    all.push(...part.items)
    after = part.next ?? undefined
  } while (after)
  return all
}

// The keys start like those of `api.useQuery`, so the same call makes both read again. A failed
// request throws in `client`, so there is always data.
const limit = 100

export const useProjects = () =>
  useQuery({
    queryKey: ['get', '/projects', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/projects', { params: { query: { limit, after } } })
        return data!
      }),
  })

export const useEnvironments = (project_id: string) =>
  useQuery({
    queryKey: ['get', '/environments', 'all', project_id],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit, after, project_id }
        const { data } = await client.GET('/environments', { params: { query } })
        return data!
      }),
  })

/** Of one project, or of all. */
export const useServices = (project_id?: string) =>
  useQuery({
    queryKey: ['get', '/services', 'all', project_id],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit, after, ...(project_id && { project_id }) }
        const { data } = await client.GET('/services', { params: { query } })
        return data!
      }),
    // Deploys also start by themselves, for example after a push.
    refetchInterval: 10_000,
  })

/** Reads again what is on the screen. For after a change. */
export function useRefresh() {
  const queries = useQueryClient()
  return useCallback(() => queries.invalidateQueries(), [queries])
}

/** The teams this person is in, each once: the ID and the name. */
export function useTeamNames() {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  return new Map(roles.map(({ id, name }) => [id, name]))
}

/** The teams in which this person may create projects, each once. */
export function useTeamsForNew() {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  const names = new Map(roles.map(({ id, name }) => [id, name]))
  return [...names]
    .filter(([team_id]) => allows(roles, 'projects.create', { team_id }))
    .map(([id, name]) => ({ id, name }))
}
