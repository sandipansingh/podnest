import type { QueryClient } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import type { LogLine, Service } from '../../api/schema'
import { readLog } from './log'
import { isRunning } from './words'

/** While something moves, and otherwise. The API has no live list of deploys. */
const SOON = 2_000
const LATER = 15_000
const PAGE = 30

export const useDeploys = (serviceId?: string) =>
  api.useInfiniteQuery(
    'get',
    '/deploys',
    { params: { query: { limit: PAGE, ...(serviceId && { service_id: serviceId }) } } },
    {
      pageParamName: 'after',
      // `undefined` would be sent as `after=0`, which finds nothing.
      initialPageParam: null,
      getNextPageParam: (last: { next?: string | null }) => last.next ?? undefined,
      refetchInterval: ({ state }) =>
        state.data?.pages.some(({ items }) => items.some(isRunning)) ? SOON : LATER,
    },
  )

export const useDeploy = (id: string, hurry: boolean) =>
  api.useQuery(
    'get',
    '/deploys/{id}',
    { params: { path: { id } } },
    {
      refetchInterval: ({ state }) =>
        hurry || (state.data && isRunning(state.data)) ? SOON : LATER,
    },
  )

export const useService = (id: string | undefined, hurry = false) =>
  api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id: id ?? '' } } },
    { enabled: Boolean(id), refetchInterval: hurry ? SOON : false },
  )

/** Whether this person may do something with an app. "No" until it is known. */
export function useCanOn(service: Service | undefined): (permission: string) => boolean {
  const can = useCan()
  const project = api.useQuery(
    'get',
    '/projects/{id}',
    { params: { path: { id: service?.project_id ?? '' } } },
    { enabled: Boolean(service) },
  )
  return (permission) =>
    service !== undefined &&
    project.data !== undefined &&
    can(permission, {
      team_id: project.data.team_id,
      project_id: service.project_id,
      environment_id: service.environment_id,
    })
}

/** After a change to a deploy: it can also change which one of its app is live. */
export const refresh = (queries: QueryClient) =>
  Promise.all(
    ['/deploys', '/deploys/{id}', '/services', '/services/{id}'].map((path) =>
      queries.invalidateQueries({ queryKey: ['get', path] }),
    ),
  )

/** So that a fast build does not draw the page for every line. */
const DRAW_EVERY = 200

/** The build log. As long as `follow` is on, it is read again whenever the server ends it. */
export function useLog(id: string, follow: boolean) {
  const [log, setLog] = useState<{ lines: LogLine[]; error?: unknown; read: boolean }>({
    lines: [],
    read: false,
  })
  useEffect(() => {
    const stop = new AbortController()
    let again: ReturnType<typeof setTimeout> | undefined
    let draw: ReturnType<typeof setTimeout> | undefined
    const read = async () => {
      // Every answer begins with the first line, so it replaces what is shown.
      const lines: LogLine[] = []
      const show = () => {
        draw = undefined
        if (!stop.signal.aborted) setLog({ lines: [...lines], read: true })
      }
      let error: unknown
      try {
        await readLog(id, stop.signal, (more) => {
          for (const line of more) lines.push(line)
          draw ??= setTimeout(show, DRAW_EVERY)
        })
        clearTimeout(draw)
        show()
      } catch (caught) {
        error = caught
      }
      if (stop.signal.aborted) return
      const lost = codeOf(error) === 'unreachable'
      if (error && !lost) setLog((now) => ({ ...now, error, read: true }))
      else if (follow || lost) again = setTimeout(read, SOON)
    }
    void read()
    return () => {
      stop.abort()
      clearTimeout(again)
      clearTimeout(draw)
    }
  }, [id, follow])
  return log
}
