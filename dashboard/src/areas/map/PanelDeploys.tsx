import { Link } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import type { ReactNode } from 'react'
import type { Deploy, Service } from '../../api/schema'
import { buttonLook, Empty, Load } from '../../ui'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { CommitId } from '../deploys/CommitId'
import { useDeploys } from '../deploys/data'
import { ago, isRunning, lasted, statusOf, summaryOf, troubleOf, waitOf } from '../deploys/words'
import { StateLine } from '../../ui/State'

const HISTORY = 8

type TitleOf = (deploy: Deploy) => string
type Props = {
  app: Service
  /** For an area that can say more about a deploy than how it began. */
  titleOf?: TitleOf
}

/** The one that visitors see stands on top, then what is on its way, and older ones below. */
export function PanelDeploys({ app, titleOf = summaryOf }: Props) {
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
              <Now key={deploy.id} deploy={deploy} title={titleOf(deploy)} />
            ))}
            {history.length > 0 && (
              <section aria-label="History" className="flex flex-col gap-3">
                <h3 className="text-[13px] font-semibold text-muted">History</h3>
                {history.map((deploy) => (
                  <Past key={deploy.id} deploy={deploy} title={titleOf(deploy)} />
                ))}
              </section>
            )}
          </div>
        )
      }}
    </Load>
  )
}

type LineProps = { deploy: Deploy; title: string }

const grounds = {
  live: 'border-live/35 bg-live/6',
  building: 'border-building/35 bg-building/6',
}

function Now({ deploy, title }: LineProps) {
  const { word, look } = statusOf(deploy)
  const took = lasted(deploy, useNow(isRunning(deploy) ? 1_000 : undefined))
  return (
    <div className={`rounded-lg border ${look === 'live' ? grounds.live : grounds.building}`}>
      <Line deploy={deploy} title={title}>
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          className={buttonLook('plain')}
        >
          View logs
        </Link>
      </Line>
      <div className="flex justify-between gap-4 border-t border-inherit px-5 py-3">
        <StateLine
          look={look}
          word={look === 'live' ? 'Visitors see this one' : (waitOf(deploy) ?? `${word}…`)}
        />
        {took && <span className="text-muted tabular-nums">{took}</span>}
      </div>
    </div>
  )
}

function Past({ deploy, title }: LineProps) {
  return (
    <div className="group relative rounded-lg border border-line bg-raised transition-colors hover:border-line-strong">
      <Line deploy={deploy} title={title}>
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          aria-label={`Open deploy ${deploy.number}`}
          className="p-2 text-muted after:absolute after:inset-0 after:rounded-lg"
        >
          <ChevronRight
            size={16}
            className="transition-transform motion-safe:group-hover:translate-x-0.5"
          />
        </Link>
      </Line>
    </div>
  )
}

function Line({ deploy, title, children }: LineProps & { children: ReactNode }) {
  const { word, look } = statusOf(deploy)
  const now = useNow()
  const trouble = troubleOf(deploy)
  return (
    <div className="flex items-center gap-4 px-5 py-4">
      <span className="w-20 shrink-0 max-md:hidden">
        <Status look={look}>{word}</Status>
      </span>
      <div className="min-w-0 flex-1 leading-snug">
        {/* Beside it there is no room for the title on a phone. */}
        <div className="mb-2 md:hidden">
          <Status look={look}>{word}</Status>
        </div>
        <p className="truncate font-medium">{title}</p>
        <p className="truncate text-[13px] text-muted">
          {trouble && <span className="text-failed">{trouble} · </span>}
          {ago(deploy.created_at, now)}
          {deploy.commit_sha && (
            <>
              {' · '}
              <CommitId of={deploy} />
            </>
          )}
          {deploy.branch && ` on ${deploy.branch}`}
        </p>
      </div>
      {children}
    </div>
  )
}
