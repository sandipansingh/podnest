import { useMutation, useQuery } from '@tanstack/react-query'
import { useRef } from 'react'
import { useCan } from '../../api/access'
import { client } from '../../api/client'
import type { Project } from '../../api/schema'
import { offerUndo } from '../../ui/changes'
import { readAll, useProjects } from '../projects/data'
import { placesFor } from './plan'

const limit = 100

/** The environments of the project's team in which this person may do all of this. */
export function usePlaces(project: Project, permissions: string[]) {
  const can = useCan()
  const projects = useProjects()
  const environments = useQuery({
    queryKey: ['get', '/environments', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/environments', { params: { query: { limit, after } } })
        return data!
      }),
  })
  return placesFor(project.team_id, projects.data ?? [], environments.data ?? [], (place) =>
    permissions.every((permission) => can(permission, place)),
  )
}

type Send<Body> = (body: Body, query: { plan?: boolean }) => Promise<{ data?: unknown }>

type Options<Body> = {
  send: Send<Body>
  /** For the offer to take it back. */
  text: (body: Body) => string
  done: (id: string, body: Body) => Promise<unknown>
}

/**
 * Asks the server first what would happen, and does it only after a yes. `look` starts it, then
 * `seen` holds the answer for a `Confirm`.
 */
export function useLookFirst<Body>({ send, text, done }: Options<Body>) {
  const started = useRef(false)
  // `gcTime` forgets what was sent, because an imported file can hold secrets.
  const look = useMutation({
    gcTime: 0,
    mutationFn: async (body: Body) => ({ body, answer: (await send(body, { plan: true })).data }),
  })
  const change = useMutation({
    gcTime: 0,
    mutationFn: async (body: Body) => (await send(body, {})).data,
    onSettled: () => {
      started.current = false
    },
    onSuccess: async (answer, body) => {
      offerUndo(text(body), answer)
      const { id } = (answer ?? {}) as { id?: string }
      if (id) await done(id, body)
    },
  })
  return {
    look: look.mutate,
    looking: look.isPending,
    problem: look.error,
    seen: look.data,
    confirm: () => {
      // A double click comes before the button is disabled.
      if (!look.data || started.current) return
      started.current = true
      change.mutate(look.data.body)
    },
    changing: change.isPending,
    changeProblem: change.error,
    close: () => {
      look.reset()
      change.reset()
    },
  }
}
