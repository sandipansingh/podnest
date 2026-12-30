import { Link, useNavigate } from '@tanstack/react-router'
import { useEffect, useState } from 'react'
import { api } from '../../api/client'
import type { Deploy } from '../../api/schema'
import { Button, Empty, Load } from '../../ui'
import { useRefresh } from '../projects/data'
import { useDeploys, useService } from './data'
import { ago, isRunning, lasted, type Look, statusOf, summaryOf } from './words'

const LOOKS: Record<Look, string> = {
  live: 'bg-live-bg text-live',
  building: 'bg-building-bg text-building',
  failed: 'bg-failed-bg text-failed',
  asleep: 'bg-asleep-bg text-asleep',
}

export function Status({ deploy, announce }: { deploy: Deploy; announce?: boolean }) {
  const { word, look } = statusOf(deploy)
  return (
    <span
      role={announce ? 'status' : undefined}
      aria-label={announce ? 'State of the deploy' : undefined}
      className={`shrink-0 rounded-sm px-2 py-0.5 ${LOOKS[look]}`}
    >
      {word}
    </span>
  )
}

/** The time now, which moves on by itself. */
function useNow(every: number) {
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), every)
    return () => clearInterval(timer)
  }, [every])
  return now
}

/** Its commit, when it began and how long it took. */
export function Facts({ deploy, number }: { deploy: Deploy; number?: boolean }) {
  const now = useNow(isRunning(deploy) ? 1_000 : 30_000)
  const took = lasted(deploy, now)
  return (
    <span className="flex flex-wrap gap-x-3 text-muted">
      {number && <span>Deploy {deploy.number}</span>}
      {deploy.branch && <span>{deploy.branch}</span>}
      {deploy.commit_sha && <code className="font-mono">{deploy.commit_sha.slice(0, 7)}</code>}
      <time
        dateTime={new Date(deploy.created_at).toISOString()}
        title={new Date(deploy.created_at).toLocaleString()}
      >
        {ago(deploy.created_at, now)}
      </time>
      {took && <span>{took}</span>}
    </span>
  )
}

/** Deploys, newest first: of one app, or of all of them with their names. */
export function DeployList({ serviceId }: { serviceId?: string }) {
  const deploys = useDeploys(serviceId)
  return (
    <Load query={deploys}>
      {({ pages }) => {
        const items = pages.flatMap((page) => page.items)
        if (items.length === 0) return <Empty>There are no deploys yet.</Empty>
        return (
          <div className="flex flex-col items-start gap-3">
            <ul className="w-full contain-inline-size divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((deploy) => (
                <li key={deploy.id}>
                  <Link
                    to="/deploys/$deployId"
                    params={{ deployId: deploy.id }}
                    className="flex items-start justify-between gap-4 px-4 py-3 hover:bg-selected"
                  >
                    <span className="flex min-w-0 flex-col">
                      <span className="truncate">
                        {!serviceId && (
                          <>
                            <AppName id={deploy.service_id} /> ·{' '}
                          </>
                        )}
                        <span>{summaryOf(deploy)}</span>
                      </span>
                      <Facts deploy={deploy} number />
                    </span>
                    <Status deploy={deploy} />
                  </Link>
                </li>
              ))}
            </ul>
            {deploys.hasNextPage && (
              <Button
                look="plain"
                disabled={deploys.isFetchingNextPage}
                onClick={() => deploys.fetchNextPage()}
              >
                Show older deploys
              </Button>
            )}
          </div>
        )
      }}
    </Load>
  )
}

function AppName({ id }: { id: string }) {
  const service = useService(id)
  return <span className="font-medium">{service.data?.name ?? 'App'}</span>
}

/** Starts a deploy, and then opens its page. */
export function useStartDeploy() {
  const refresh = useRefresh()
  const navigate = useNavigate()
  return api.useMutation('post', '/services/{id}/deploys', {
    onSuccess: async (answer) => {
      void refresh()
      // Without an ID it was only planned, and nothing started.
      if (!('id' in answer)) return
      await navigate({ to: '/deploys/$deployId', params: { deployId: answer.id } })
    },
  })
}
