import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Empty, Load, Planned, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { CronForm } from './CronForm'
import { type Cron, type CronRun, isOpen, REASONS, stateOf, time, took } from './cron'

/** The scheduled jobs of an app or a Compose project, inside its page. */
export default function AppCrons({ app, project }: { app: Service; project: Project }) {
  const [adding, setAdding] = useState(false)
  const crons = api.useQuery(
    'get',
    '/services/{id}/crons',
    { params: { path: { id: app.id }, query: { limit: 100 } } },
    // So that the next time moves on.
    { refetchInterval: 30_000 },
  )
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  }
  const mayChange = can('services.update', place)

  return (
    <div className="flex flex-col gap-8">
      <section className="flex flex-col gap-3">
        <div className="flex min-h-9 items-center justify-between gap-4">
          <h2 className="font-medium">Commands that run at fixed times</h2>
          {crons.data && mayChange && !adding && (
            <Button onClick={() => setAdding(true)}>Add job</Button>
          )}
        </div>
        {adding && <CronForm app={app} close={() => setAdding(false)} />}
        <Load query={crons}>
          {({ items }) =>
            items.length === 0 ? (
              !adding && (
                <Empty>
                  {app.kind === 'compose' ? 'This project' : 'This app'} has no scheduled jobs yet.
                </Empty>
              )
            ) : (
              <ul className="divide-y divide-line rounded-md border border-line bg-panel">
                {items.map((cron) => (
                  <Row
                    key={cron.id}
                    app={app}
                    cron={cron}
                    mayChange={mayChange}
                    maySeeRuns={can('logs.read', place)}
                  />
                ))}
              </ul>
            )
          }
        </Load>
      </section>
      {can('servers.run') && (
        <section className="flex flex-col gap-3">
          <h2 className="font-medium">Commands on the server itself</h2>
          <Planned />
        </section>
      )}
    </div>
  )
}

type RowProps = { app: Service; cron: Cron; mayChange: boolean; maySeeRuns: boolean }

function Row({ app, cron, mayChange, maySeeRuns }: RowProps) {
  const refresh = useRefresh()
  const [open, setOpen] = useState<'change' | 'runs' | 'delete'>()
  const toggle = (part: 'change' | 'runs') => setOpen(open === part ? undefined : part)
  const params = { path: { id: app.id, item: cron.id } }
  const run = api.useMutation('post', '/services/{id}/crons/{item}/run', {
    onSuccess: async () => {
      if (maySeeRuns) setOpen('runs')
      await refresh()
    },
  })
  const remove = api.useMutation('delete', '/services/{id}/crons/{item}', {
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
                look="plain"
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
                look="plain"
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
      {open === 'change' && <CronForm app={app} cron={cron} close={() => setOpen(undefined)} />}
      {open === 'runs' && <Runs serviceId={app.id} cron={cron} />}
      {open === 'delete' && (
        <Confirm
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

function Runs({ serviceId, cron }: { serviceId: string; cron: Cron }) {
  const runs = api.useQuery(
    'get',
    '/services/{id}/crons/{item}/runs',
    { params: { path: { id: serviceId, item: cron.id }, query: { limit: 20 } } },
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
                <Run key={run.id} run={run} timeZone={cron.time_zone} />
              ))}
            </ul>
          )
        }
      </Load>
    </section>
  )
}

function Run({ run, timeZone }: { run: CronRun; timeZone: string }) {
  const { word, look } = stateOf(run)
  return (
    <li className="flex flex-col gap-2">
      <p className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className={`rounded-sm px-2 py-0.5 ${look}`}>{word}</span>
        <time dateTime={new Date(run.due_at).toISOString()}>{time(run.due_at, timeZone)}</time>
        <span className="text-muted">
          {[REASONS[run.reason], took(run)].filter(Boolean).join(' · ')}
        </span>
      </p>
      {run.message && <p className="text-muted">{run.message}</p>}
      {run.output && (
        <details className="contain-inline-size">
          <summary className="cursor-pointer">Output</summary>
          <pre className="mt-2 max-h-96 overflow-auto rounded-sm bg-page p-3 font-mono whitespace-pre-wrap wrap-anywhere">
            {run.output}
          </pre>
        </details>
      )}
    </li>
  )
}
