import { Link } from '@tanstack/react-router'
import { ArrowRight } from 'lucide-react'
import type { ReactNode } from 'react'
import type { Deploy, Service } from '../../api/schema'
import { buttonLook, Empty, Load } from '../../ui'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { useDeploys } from '../deploys/data'
import { ago, isRunning, lasted, statusOf, summaryOf } from '../deploys/words'
import { StateLine } from '../../ui/State'

const HISTORY = 8

/** The one that visitors see stands on top, then what is on its way, and older ones below. */
export function PanelDeploys({ app }: { app: Service }) {
  const deploys = useDeploys(app.id)
  return (
    <Load query={deploys}>
      {({ pages }) => {
        const all = pages.flatMap((page) => page.items)
        if (all.length === 0) return <Empty>There are no deploys yet.</Empty>
        const first = all.filter((one) => one.live || isRunning(one))
        const history = all.filter((one) => !first.includes(one)).slice(0, HISTORY)
        return (
          <div className="flex flex-col gap-6">
            {first.map((deploy) => (
              <Now key={deploy.id} deploy={deploy} />
            ))}
            {history.length > 0 && (
              <section aria-label="History" className="flex flex-col gap-3">
                <h3 className="text-[13px] font-semibold text-muted">History</h3>
                {history.map((deploy) => (
                  <Past key={deploy.id} deploy={deploy} />
                ))}
              </section>
            )}
          </div>
        )
      }}
    </Load>
  )
}

const grounds = {
  live: 'border-live/35 bg-live/6',
  building: 'border-building/35 bg-building/6',
}

function Now({ deploy }: { deploy: Deploy }) {
  const { word, look } = statusOf(deploy)
  const took = lasted(deploy, useNow(isRunning(deploy) ? 1_000 : undefined))
  return (
    <div className={`rounded-lg border ${look === 'live' ? grounds.live : grounds.building}`}>
      <Line deploy={deploy}>
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          className={buttonLook('plain')}
        >
          View logs
        </Link>
      </Line>
      <div className="flex justify-between gap-4 border-t border-inherit px-5 py-3">
        <StateLine look={look} word={look === 'live' ? 'Visitors see this one' : `${word}…`} />
        {took && <span className="text-muted tabular-nums">{took}</span>}
      </div>
    </div>
  )
}

function Past({ deploy }: { deploy: Deploy }) {
  return (
    <div className="relative rounded-lg border border-line bg-raised transition-colors hover:border-line-strong">
      <Line deploy={deploy}>
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          aria-label={`Open deploy ${deploy.number}`}
          className="p-2 text-muted after:absolute after:inset-0 after:rounded-lg"
        >
          <ArrowRight size={16} />
        </Link>
      </Line>
    </div>
  )
}

function Line({ deploy, children }: { deploy: Deploy; children: ReactNode }) {
  const { word, look } = statusOf(deploy)
  const now = useNow()
  return (
    <div className="flex items-center gap-4 px-5 py-4">
      <span className="w-20 shrink-0">
        <Status look={look}>{word}</Status>
      </span>
      <div className="min-w-0 flex-1 leading-snug">
        <p className="truncate font-medium">{summaryOf(deploy)}</p>
        <p className="truncate text-[13px] text-muted">
          {ago(deploy.created_at, now)}
          {deploy.commit_sha && (
            <>
              {' · '}
              <code className="font-mono">{deploy.commit_sha.slice(0, 7)}</code>
            </>
          )}
          {deploy.branch && ` on ${deploy.branch}`}
        </p>
      </div>
      {children}
    </div>
  )
}
