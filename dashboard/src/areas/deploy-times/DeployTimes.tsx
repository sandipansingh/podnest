import { CalendarClock, CalendarOff, Hourglass } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, ReadDeployTimes, Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { PlanForm } from './PlanForm'
import { QuietForm } from './QuietForm'
import { inWords, moment } from './times'

/** When an app is deployed: which deploy waits, which one is planned, and the times without any. */
export function DeployTimes({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const place = { ...app, team_id: project.team_id }
  const params = { path: { id: app.id } }
  const { data } = api.useQuery(
    'get',
    '/services/{id}/deploy-times',
    { params },
    { refetchInterval: 10_000 },
  )
  const [open, setOpen] = useState<'plan' | 'quiet'>()
  const mayDeploy = can('deploys.create', place)
  const mayChange = can('services.update', place)
  // An app without any of it has only the buttons, so somebody who may not use them sees nothing.
  if (!data) return null
  const { times, waiting, planned } = data
  const empty = !times && !waiting && !planned
  if (empty && !mayDeploy && !mayChange) return null
  const close = () => setOpen(undefined)
  return (
    <section
      aria-label="Deploy times"
      className="divide-y divide-line rounded-lg border border-line bg-raised shadow-card"
    >
      {waiting && (
        <Waiting app={app} waiting={waiting} may={mayDeploy && mayChange} times={data} />
      )}
      {planned && (
        <Planned app={app} planned={planned} may={mayDeploy} again={() => setOpen('plan')} />
      )}
      <Row
        icon={times ? <CalendarOff size={16} /> : <CalendarClock size={16} />}
        title={times ? 'No deploys at these times' : 'Deploys start at any time'}
        actions={
          <>
            {mayDeploy && !planned && (
              <Button look="plain" onClick={() => setOpen('plan')}>
                Plan a deploy
              </Button>
            )}
            {mayChange && (
              <Button look="plain" onClick={() => setOpen('quiet')}>
                {times ? 'Change' : 'Choose quiet times'}
              </Button>
            )}
          </>
        }
      >
        {times ? (
          <>
            <ul>
              {times.quiet.map((quiet, index) => (
                <li key={index}>{inWords(quiet)}</li>
              ))}
            </ul>
            <p>By the clock of {times.time_zone}. Going back to an earlier deploy always works.</p>
          </>
        ) : (
          'You can plan one, or choose times when none starts, such as Friday evening.'
        )}
      </Row>
      {open === 'plan' && <PlanForm app={app} times={data} close={close} />}
      {open === 'quiet' && <QuietForm app={app} times={times ?? undefined} close={close} />}
    </section>
  )
}

function Row(props: {
  icon: ReactNode
  title: string
  children: ReactNode
  actions?: ReactNode
  error?: unknown
}) {
  return (
    <div className="flex flex-col gap-3 p-5">
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
        <div className="min-w-0 flex-1 basis-80">
          <p className="flex items-center gap-2 font-medium">
            <span className="text-muted">{props.icon}</span>
            {props.title}
          </p>
          <div className="wrap-anywhere text-muted">{props.children}</div>
        </div>
        <div className="flex flex-wrap gap-2">{props.actions}</div>
      </div>
      <Problem error={props.error} />
    </div>
  )
}

function Waiting(props: {
  app: Service
  waiting: NonNullable<ReadDeployTimes['waiting']>
  times: ReadDeployTimes
  may: boolean
}) {
  const { app, waiting } = props
  const refresh = useRefresh()
  const [asks, setAsks] = useState(false)
  const start = api.useMutation('post', '/services/{id}/deploy-times/start-now', {
    onSuccess: async () => {
      setAsks(false)
      await refresh()
    },
  })
  return (
    <Row
      icon={<Hourglass size={16} />}
      title={`Deploy ${waiting.number} waits until ${moment(waiting.starts_at)}`}
      actions={
        props.may && (
          <Button look="warn-soft" onClick={() => setAsks(true)}>
            Start it now
          </Button>
        )
      }
    >
      This app is not deployed at this time. It starts with the env vars and settings of that
      moment, and a newer deploy replaces it.
      {asks && (
        <Confirm
          title={`Start deploy ${waiting.number} now?`}
          action="Start it now"
          look="warn"
          pending={start.isPending}
          error={start.error}
          close={() => {
            start.reset()
            setAsks(false)
          }}
          onConfirm={() =>
            start.mutate({
              params: { path: { id: app.id } },
              body: { deploy_id: waiting.deploy_id },
            })
          }
        >
          <p className="text-muted">
            Someone chose this as a time without deploys. The quiet times stay as they are.
          </p>
        </Confirm>
      )}
    </Row>
  )
}

function Planned(props: {
  app: Service
  planned: NonNullable<ReadDeployTimes['planned']>
  may: boolean
  again: () => void
}) {
  const { app, planned, may } = props
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/services/{id}/planned-deploy', {
    onSuccess: async (answer) => {
      offerUndo('The planned deploy was taken away.', answer)
      await refresh()
    },
  })
  const commit = planned.commit_sha?.slice(0, 7)
  return (
    <Row
      icon={<CalendarClock size={16} />}
      title={
        planned.error
          ? `The deploy planned for ${moment(planned.at)} did not start`
          : `A deploy is planned for ${moment(planned.at)}`
      }
      error={remove.error}
      actions={
        may && (
          <>
            <Button look="plain" onClick={props.again}>
              {planned.error ? 'Plan it again' : 'Change'}
            </Button>
            <Button
              look="quiet"
              disabled={remove.isPending}
              onClick={() => remove.mutate({ params: { path: { id: app.id } } })}
            >
              Take away
            </Button>
          </>
        )
      }
    >
      {planned.error ? (
        <p className="text-failed">{planned.error}</p>
      ) : commit ? (
        `It deploys the commit ${commit}.`
      ) : (
        'It deploys the newest version of that moment.'
      )}
    </Row>
  )
}
