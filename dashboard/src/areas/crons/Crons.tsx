import { Link } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import { api } from '../../api/client'
import { Button, Empty, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { CronForm } from './CronForm'
import {
  type At,
  type Cron,
  type CronRun,
  isOpen,
  mayStop,
  placeOf,
  REASONS,
  stateOf,
  time,
  took,
} from './cron'

type Props = { at: At; mayChange: boolean; maySeeRuns: boolean }

/** The scheduled jobs of an app or of a server. */
export function Crons(props: Props) {
  const { at, mayChange } = props
  const [adding, setAdding] = useState(false)
  const crons = api.useQuery(
    'get',
    at.crons,
    { params: { path: { id: at.id }, query: { limit: 100 } } },
    // So that the next time moves on.
    { refetchInterval: 30_000 },
  )
  return (
    <section className="flex flex-col gap-3">
      <div className="flex min-h-9 items-center justify-between gap-4">
        <h2 className="font-medium">Commands that run at fixed times</h2>
        {crons.data && mayChange && !adding && (
          <Button look="plain" onClick={() => setAdding(true)}>
            Add job
          </Button>
        )}
      </div>
      {adding && <CronForm at={at} close={() => setAdding(false)} />}
      <Load query={crons}>
        {({ items }) =>
          items.length === 0 ? (
            !adding && <Empty>This {placeOf(at)} has no scheduled jobs yet.</Empty>
          ) : (
            <>
              <ul className="divide-y divide-line rounded-md border border-line bg-panel">
                {items.map((cron) => (
                  <Row key={cron.id} cron={cron} {...props} />
                ))}
              </ul>
              <p className="max-w-prose text-muted">
                If a job fails at its time, the team gets one message, and another when it works
                again.{' '}
                <Link to="/servers/alert-places" className="underline">
                  Where alerts go
                </Link>
              </p>
            </>
          )
        }
      </Load>
    </section>
  )
}

type RowProps = Props & { cron: Cron }

function Row({ at, cron, mayChange, maySeeRuns }: RowProps) {
  const refresh = useRefresh()
  const [open, setOpen] = useState<'change' | 'runs' | 'delete'>()
  const toggle = (part: 'change' | 'runs') => setOpen(open === part ? undefined : part)
  const params = { path: { id: at.id, item: cron.id } }
  const run = api.useMutation('post', `${at.crons}/{item}/run`, {
    onSuccess: async () => {
      if (maySeeRuns) setOpen('runs')
      await refresh()
    },
  })
  const remove = api.useMutation('delete', `${at.crons}/{item}`, {
    onSuccess: async (answer) => {
      setOpen(undefined)
      offerUndo(`${cron.name} was deleted.`, answer)
      await refresh()
    },
  })

  return (
    <li className="flex flex-col gap-4 px-4 py-3">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <div className="flex min-w-0 flex-col gap-1">
          <h3 className="font-medium wrap-anywhere">{cron.name}</h3>
          <code className="font-mono whitespace-pre-wrap wrap-anywhere">{cron.command}</code>
          <p className="text-muted">
            {cron.part && `In ${cron.part} · `}
            {cron.user && `As ${cron.user} · `}
            {cron.own_copy && 'In a fresh copy · '}
            {cron.no_shell && 'Without a shell · '}
            <span className="font-mono">{cron.schedule}</span> · {cron.time_zone} ·{' '}
            {cron.next_at == null ? 'Switched off' : `Next: ${time(cron.next_at, cron.time_zone)}`}
          </p>
        </div>
        <span className="ml-auto flex flex-wrap gap-2">
          {maySeeRuns && (
            <Button
              look="plain"
              aria-label={`Runs of ${cron.name}`}
              aria-expanded={open === 'runs'}
              onClick={() => toggle('runs')}
            >
              Runs
            </Button>
          )}
          {mayChange && (
            <>
              <Button
                look="go-soft"
                aria-label={`Run ${cron.name} now`}
                disabled={run.isPending}
                onClick={() => run.mutate({ params })}
              >
                Run now
              </Button>
              <Button
                look="plain"
                aria-label={`Change ${cron.name}`}
                aria-expanded={open === 'change'}
                onClick={() => toggle('change')}
              >
                Change
              </Button>
              <Button
                look="danger-soft"
                aria-label={`Delete ${cron.name}`}
                onClick={() => setOpen('delete')}
              >
                Delete
              </Button>
            </>
          )}
        </span>
      </div>
      <Problem error={run.error} />
      {open === 'change' && <CronForm at={at} cron={cron} close={() => setOpen(undefined)} />}
      {open === 'runs' && <Runs at={at} cron={cron} mayChange={mayChange} />}
      {open === 'delete' && (
        <Confirm
          look="danger"
          title={`Delete ${cron.name}?`}
          action="Delete job"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={() => setOpen(undefined)}
        >
          <p>
            If it runs now, it is stopped. You can undo this, but what its runs wrote does not come
            back.
          </p>
        </Confirm>
      )}
    </li>
  )
}

type RunsProps = { at: At; cron: Cron; mayChange: boolean }

function Runs({ at, cron, mayChange }: RunsProps) {
  const runs = api.useQuery(
    'get',
    `${at.crons}/{item}/runs`,
    { params: { path: { id: at.id, item: cron.id }, query: { limit: 20 } } },
    { refetchInterval: ({ state }) => (state.data?.items.some(isOpen) ? 2_000 : 30_000) },
  )
  return (
    <section aria-label={`Runs of ${cron.name}`}>
      <Load query={runs}>
        {({ items }) =>
          items.length === 0 ? (
            <p className="text-muted">It has not run yet.</p>
          ) : (
            <ul className="flex flex-col gap-3">
              {items.map((run) => (
                <Run key={run.id} at={at} cron={cron} run={run} mayChange={mayChange} />
              ))}
            </ul>
          )
        }
      </Load>
    </section>
  )
}

function Run({ at, cron, run, mayChange }: RunsProps & { run: CronRun }) {
  const refresh = useRefresh()
  const [asked, setAsked] = useState(false)
  // Whoever saw it run wants to see what it writes, also after its end.
  const [watched] = useState(isOpen(run))
  const stop = api.useMutation('post', `${at.crons}/{item}/runs/{run}/stop`, {
    onSuccess: async () => {
      setAsked(false)
      await refresh()
    },
  })
  const { word, look } = stateOf(run)
  return (
    <li className="flex flex-col gap-2">
      <p className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className={`rounded-sm px-2 py-0.5 ${look}`}>{word}</span>
        <time dateTime={new Date(run.due_at).toISOString()}>
          {time(run.due_at, cron.time_zone)}
        </time>
        <span className="text-muted">
          {[REASONS[run.reason], took(run)].filter(Boolean).join(' · ')}
        </span>
        {mayChange && mayStop(run) && (
          <Button
            look="warn-soft"
            aria-label={`Stop this run of ${cron.name}`}
            onClick={() => setAsked(true)}
          >
            Stop
          </Button>
        )}
      </p>
      {asked && mayStop(run) && (
        <Confirm
          look="warn"
          title={`Stop this run of ${cron.name}?`}
          action="Stop run"
          pending={stop.isPending}
          error={stop.error}
          onConfirm={() =>
            stop.mutate({ params: { path: { id: at.id, item: cron.id, run: run.id } } })
          }
          close={() => setAsked(false)}
        >
          <p>What it did until now stays. The job runs again at its next time.</p>
        </Confirm>
      )}
      {run.message && <p className="text-muted">{run.message}</p>}
      {run.output && (
        <details className="contain-inline-size" open={watched || undefined}>
          <summary className="cursor-pointer">Output</summary>
          <Output text={run.output} />
        </details>
      )}
    </li>
  )
}

/** New lines come by themselves while it runs. */
function Output({ text }: { text: string }) {
  const lines = useRef<HTMLPreElement>(null)
  // Stays at the end, unless a person scrolled up to read.
  const atEnd = useRef(true)
  useEffect(() => {
    const element = lines.current
    if (element && atEnd.current) element.scrollTop = element.scrollHeight
  })
  return (
    <pre
      ref={lines}
      onScroll={({ currentTarget: { scrollTop, scrollHeight, clientHeight } }) => {
        atEnd.current = scrollHeight - scrollTop - clientHeight < 40
      }}
      className="mt-2 max-h-96 overflow-auto rounded-sm bg-page p-3 font-mono whitespace-pre-wrap wrap-anywhere"
    >
      {text}
    </pre>
  )
}
