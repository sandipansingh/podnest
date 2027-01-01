import { useQuery } from '@tanstack/react-query'
import { client } from '../../api/client'
import { readAll } from '../projects/data'

// The keys start like those of `api.useQuery`, so the same call makes both read again. A failed
// request throws in `client`, so there is always data.
const limit = 100

export const useTeams = () =>
  useQuery({
    queryKey: ['get', '/teams', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/teams', { params: { query: { limit, after } } })
        return data!
      }),
  })

export const useMembers = (team_id: string) =>
  useQuery({
    queryKey: ['get', '/members', 'all', team_id],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit, after, team_id }
        const { data } = await client.GET('/members', { params: { query } })
        return data!
      }),
  })

/** Also those whose link is too old. */
export const useInvites = (team_id: string) =>
  useQuery({
    queryKey: ['get', '/invites', 'all', team_id],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit, after, team_id, expired: true }
        const { data } = await client.GET('/invites', { params: { query } })
        return data!
      }),
  })

/** The built-in roles and those of the team. */
export const useRoles = (team_id: string) =>
  useQuery({
    queryKey: ['get', '/roles', 'all', team_id],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit, after, team_id }
        const { data } = await client.GET('/roles', { params: { query } })
        return data!
      }),
  })

/** Those of every team, because the API has no filter for it. */
export const useLimits = () =>
  useQuery({
    queryKey: ['get', '/limits', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/limits', { params: { query: { limit, after } } })
        return data!
      }),
  })

export const useAllEnvironments = () =>
  useQuery({
    queryKey: ['get', '/environments', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/environments', { params: { query: { limit, after } } })
        return data!
      }),
  })

export const useAllServices = () =>
  useQuery({
    queryKey: ['get', '/services', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/services', { params: { query: { limit, after } } })
        return data!
      }),
  })
