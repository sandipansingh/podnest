import { Link, useNavigate } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { api } from '../../api/client'
import type { Deploy } from '../../api/schema'
import { Button, buttonLook, Empty, Load } from '../../ui'
import { useNow } from '../../ui/now'
import { StateLine } from '../../ui/State'
import { Status } from '../../ui/Status'
import { useRefresh } from '../projects/data'
import { useDeploys } from './data'
import { ago, isRunning, lasted, statusOf, stepNow, summaryOf, troubleOf } from './words'

/** Boxes for what is on its way or went wrong, in the color of its status. */
export const grounds = {
  live: 'border-live/35 bg-live/6',
  building: 'border-building/35 bg-building/6',
  failed: 'border-failed/35 bg-failed/6',
  asleep: 'border-line bg-raised',
}

/** Pops when `to` changes while someone looks, and stands still when the page opens. */
export function Answer({ to, children }: { to: string; children: ReactNode }) {
  const [first] = useState(to)
  const [changed, setChanged] = useState(false)
  if (!changed && to !== first) setChanged(true)
  return (
    <span
      key={to}
      className={`inline-flex min-w-0 origin-left ${changed ? 'motion-safe:animate-pop' : ''}`}
    >
      {children}
    </span>
  )
}

export function When({ at }: { at: number }) {
  const now = useNow()
  const date = new Date(at)
  return (
    <time dateTime={date.toISOString()} title={date.toLocaleString()}>
      {ago(at, now)}
    </time>
  )
}

/** How long it took, or runs already. */
export function Took({ deploy, or = null }: { deploy: Deploy; or?: ReactNode }) {
  return lasted(deploy, useNow(isRunning(deploy) ? 1_000 : undefined)) ?? or
}

export function Commit({ deploy }: { deploy: Deploy }) {
  return (
    <>
      {deploy.commit_sha && <code className="font-mono">{deploy.commit_sha.slice(0, 7)}</code>}
      {deploy.branch && ` on ${deploy.branch}`}
    </>
  )
}

/** The deploys of one app. What visitors see and what is on its way stand on top, older ones below. */
export function DeployList({ serviceId }: { serviceId: string }) {
  const deploys = useDeploys(serviceId)
  return (
    <Load query={deploys}>
      {({ pages }) => {
        const all = pages.flatMap((page) => page.items)
        if (all.length === 0) {
          return <Empty>There are no deploys yet. The first one shows here with its log.</Empty>
        }
        const first = all.filter((one) => one.live || isRunning(one))
        const history = all.filter((one) => !first.includes(one))
        return (
          <div className="contain-inline-size flex flex-col gap-6">
            {first.length > 0 && (
              <ul aria-label="Now" className="flex flex-col gap-3">
                {first.map((deploy) => (
                  <Now key={deploy.id} deploy={deploy} />
                ))}
              </ul>
            )}
            {history.length > 0 && (
              <section aria-label="History" className="flex flex-col gap-3">
                <h2 className="text-[13px] font-semibold text-muted">History</h2>
                <ul className="flex flex-col gap-3">
                  {history.map((deploy) => (
                    <Past key={deploy.id} deploy={deploy} />
                  ))}
                </ul>
              </section>
            )}
            <Older deploys={deploys} />
          </div>
        )
      }}
    </Load>
  )
}

export function Older({ deploys }: { deploys: ReturnType<typeof useDeploys> }) {
  if (!deploys.hasNextPage) return null
  return (
    <Button
      look="plain"
      className="self-start"
      disabled={deploys.isFetchingNextPage}
      onClick={() => deploys.fetchNextPage()}
    >
      Show older deploys
    </Button>
  )
}

function Now({ deploy }: { deploy: Deploy }) {
  const { word, look } = statusOf(deploy)
  return (
    <li
      className={`rounded-lg border motion-safe:transition-colors motion-safe:duration-300 ${grounds[deploy.live ? 'live' : 'building']}`}
    >
      <Line deploy={deploy}>
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          aria-label={`View logs of deploy ${deploy.number}`}
          className={buttonLook('plain')}
        >
          View logs
        </Link>
      </Line>
      <div className="flex justify-between gap-4 border-t border-inherit px-5 py-3">
        <Answer to={look}>
          <StateLine
            look={look}
            word={deploy.live ? 'Visitors see this one' : (stepNow(deploy) ?? word)}
          />
        </Answer>
        <span className="shrink-0 text-muted tabular-nums">
          <Took deploy={deploy} />
        </span>
      </div>
    </li>
  )
}

function Past({ deploy }: { deploy: Deploy }) {
  return (
    <li className="group relative rounded-lg border border-line bg-raised transition-colors hover:border-line-strong hover:bg-selected">
      <Line deploy={deploy}>
        <span className="text-muted tabular-nums max-md:hidden">
          <Took deploy={deploy} />
        </span>
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          aria-label={`Open deploy ${deploy.number}`}
          className="p-2 text-muted after:absolute after:inset-0 after:rounded-lg"
        >
          <ChevronRight
            size={16}
            className="motion-safe:transition-transform motion-safe:group-hover:translate-x-0.5"
          />
        </Link>
      </Line>
    </li>
  )
}

function Line({ deploy, children }: { deploy: Deploy; children: ReactNode }) {
  const { word, look } = statusOf(deploy)
  const trouble = troubleOf(deploy)
  return (
    <div className="flex items-center gap-4 px-5 py-4 max-md:flex-wrap max-md:gap-y-3">
      <span className="w-24 shrink-0 max-md:w-full">
        <Status look={look}>{word}</Status>
      </span>
      <div className="min-w-0 flex-1 leading-snug">
        <p className="truncate font-medium">{summaryOf(deploy)}</p>
        <p className="truncate text-[13px] text-muted">
          {trouble && <span className="text-failed">{trouble} · </span>}
          Deploy {deploy.number} · <When at={deploy.created_at} />
          {(deploy.commit_sha || deploy.branch) && ' · '}
          <Commit deploy={deploy} />
        </p>
      </div>
      {children}
    </div>
  )
}

/** Starts a deploy, and then opens its page. */
export function useStartDeploy() {
  const onSuccess = useOpenDeploy()
  return api.useMutation('post', '/services/{id}/deploys', { onSuccess })
}

/** Gives the live version new env vars without a build, and shows that deploy. */
export function useApplyEnv() {
  const onSuccess = useOpenDeploy()
  return api.useMutation('post', '/services/{id}/apply-env', { onSuccess })
}

function useOpenDeploy() {
  const refresh = useRefresh()
  const navigate = useNavigate()
  return async (answer: object) => {
    void refresh()
    // Without an ID it was only planned, and nothing started.
    if (!('id' in answer)) return
    await navigate({ to: '/deploys/$deployId', params: { deployId: String(answer.id) } })
  }
}
