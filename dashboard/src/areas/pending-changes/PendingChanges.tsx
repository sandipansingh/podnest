import { Link } from '@tanstack/react-router'
import { Hourglass, Rocket } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { PendingChange, PendingChanges as All, Project, Service } from '../../api/schema'
import { Button, buttonLook, Problem } from '../../ui'
import { List } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { useApplyEnv, useStartDeploy, When } from '../deploys/parts'
import { CHANGES, gapsOf, kindOf, lineOf, nameOf, noteOf, valueOf, whoOf } from './words'

type Props = {
  app: Service
  project: Project
  /** The address of the app's page. */
  base: string
}

/**
 * Says how many changes are saved and not live, and shows them. It takes no room while there are
 * none, and says nothing if it cannot read them, because the page works without it.
 */
export function PendingChanges({ app, project, base }: Props) {
  const [open, setOpen] = useState(false)
  const pending = api.useQuery(
    'get',
    '/services/{id}/pending-changes',
    { params: { path: { id: app.id } } },
    { enabled: Boolean(app.live_deploy_id), refetchInterval: 10_000 },
  )
  const start = useStartDeploy()
  const apply = useApplyEnv()
  const can = useCan()
  const all = app.live_deploy_id ? pending.data : undefined
  const line = all && lineOf(all, app)
  if (!all || !line) return null

  const mayDeploy =
    line.deploy && app.source && can('deploys.create', { ...app, team_id: project.team_id })
  const busy = start.isPending || apply.isPending
  const problem = <Problem error={apply.error ?? start.error} />
  const params = { path: { id: app.id } }
  const deploy = mayDeploy && (
    <>
      {all.without_build && !app.auto_deploy_paused_at && (
        <Button
          look="plain"
          title="The same version starts again with the new env vars"
          disabled={busy}
          onClick={() => apply.mutate({ params })}
        >
          Apply without building
        </Button>
      )}
      <Button look="go-soft" disabled={busy} onClick={() => start.mutate({ params, body: {} })}>
        <Rocket size={16} />
        Deploy now
      </Button>
    </>
  )
  return (
    <section
      aria-label="Changes that are not live"
      className="flex flex-col gap-3 rounded-lg border border-line bg-raised px-5 py-4 shadow-card"
    >
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
        <div className="flex min-w-0 gap-3">
          <Hourglass size={16} className="mt-0.5 shrink-0 text-muted" />
          <div className="min-w-0">
            <p className="font-medium">{line.text}</p>
            {line.about && <p className="text-muted">{line.about}</p>}
          </div>
        </div>
        <div className="flex flex-wrap gap-2">
          <Button look="plain" onClick={() => setOpen(true)}>
            Show changes
          </Button>
          {app.auto_deploy_paused_at && (
            <Link to={`${base}/deploys`} className={buttonLook('plain')}>
              Open deploys
            </Link>
          )}
          {deploy}
        </div>
      </div>
      {!open && problem}
      {open && (
        <Window title={line.text} close={() => setOpen(false)} wide>
          <section
            aria-label="What changed"
            // First to be focused, so that a long list opens at its top and scrolls by keyboard.
            // oxlint-disable-next-line jsx-a11y/no-noninteractive-tabindex
            tabIndex={0}
            className="flex max-h-[60vh] flex-col gap-4 overflow-y-auto rounded-md"
          >
            <Changes all={all} />
          </section>
          {problem}
          <div className="flex justify-end gap-2">
            <Button look="plain" onClick={() => setOpen(false)}>
              Close
            </Button>
            {deploy}
          </div>
        </Window>
      )}
    </section>
  )
}

function Changes({ all }: { all: All }) {
  const gaps = gapsOf(all)
  return (
    <>
      {all.changes.length > 0 && (
        <List label="Changes">
          {all.changes.map((change) => (
            <Change key={`${change.kind} ${change.name}`} change={change} />
          ))}
        </List>
      )}
      {gaps.length > 0 && (
        <ul className="flex flex-col gap-1 text-muted">
          {gaps.map((gap) => (
            <li key={gap} className="wrap-anywhere">
              {gap}
            </li>
          ))}
        </ul>
      )}
    </>
  )
}

function Change({ change }: { change: PendingChange }) {
  const { before, after, by } = change
  const kind = kindOf(change)
  const note = noteOf(change)
  return (
    <li className="flex flex-col gap-2 px-4 py-3">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4">
        <p className="min-w-0 font-medium wrap-anywhere">
          <span className={change.kind === 'env_var' ? 'font-mono' : ''}>{nameOf(change)}</span>
          <span className="font-normal text-muted">
            {kind && ` · ${kind}`} · {CHANGES[change.change]}
          </span>
        </p>
        {by && (
          <p className="text-[13px] text-muted wrap-anywhere">
            {whoOf(by)}, <When at={by.at} />
          </p>
        )}
      </div>
      {note ? (
        <p className="text-muted">{note}</p>
      ) : (
        <dl className="grid grid-cols-1 gap-x-6 gap-y-2 md:grid-cols-2">
          <Value title="Live">
            <Text change={change} value={before} />
          </Value>
          <Value title="Next deploy">
            <Text change={change} value={after} />
          </Value>
        </dl>
      )}
    </li>
  )
}

const Value = ({ title, children }: { title: string; children: ReactNode }) => (
  <div className="min-w-0">
    <dt className="text-[13px] text-muted">{title}</dt>
    <dd className="max-h-40 overflow-y-auto whitespace-pre-wrap wrap-anywhere">{children}</dd>
  </div>
)

function Text({ change, value }: { change: PendingChange; value: unknown }) {
  const text = valueOf(change, value)
  if (value === null || value === undefined || value === '') {
    return <span className="text-muted">{text}</span>
  }
  return change.kind === 'env_var' ? <span className="font-mono text-[13px]">{text}</span> : text
}
