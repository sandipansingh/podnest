import { Link, useNavigate, useParams } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Deploy, Project, Service } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { DeployList } from '../deploys/parts'
import EnvVars from '../projects/EnvVars'
import { useRefresh } from '../projects/data'
import { TabLinks, Trail } from '../projects/tabs'
import { useInstalled, useTemplate } from './data'
import { isStopped, stateOf, templateOf } from './words'

export default function Installed() {
  const { serviceId = '' } = useParams({ strict: false }) as { serviceId?: string }
  const { service, newest } = useInstalled(serviceId)
  const project_id = service.data?.project_id ?? ''
  const project = api.useQuery(
    'get',
    '/projects/{id}',
    { params: { path: { id: project_id } } },
    { enabled: project_id !== '' },
  )
  return (
    <Load query={service}>
      {(found) =>
        found.kind === 'template' ? (
          <Load query={project}>
            {(inside) => <Page service={found} project={inside} newest={newest} />}
          </Load>
        ) : (
          <Empty>This is not a one-click service.</Empty>
        )
      }
    </Load>
  )
}

type Props = { service: Service; project: Project; newest: Deploy | undefined }

const TABS = [
  { path: 'deploys', title: 'Deploys' },
  { path: 'env-vars', title: 'Env vars' },
  { path: 'settings', title: 'Settings' },
]

const COLORS = {
  live: 'text-live',
  building: 'text-building',
  failed: 'text-failed',
  asleep: 'text-asleep',
}

function Page(props: Props) {
  const { service, project, newest } = props
  const { tab } = useParams({ strict: false }) as { tab?: string }
  const { word, look } = stateOf(service, newest)
  return (
    <div>
      <Trail
        steps={[
          { to: '/projects', title: 'Projects' },
          { to: `/projects/${project.id}`, title: project.name },
        ]}
      />
      <Screen
        title={service.name}
        actions={
          <output aria-label="State of the service" className={COLORS[look]}>
            {word}
          </output>
        }
      >
        <TabLinks base={`/templates/installed/${service.id}`} first="Overview" tabs={TABS} />
        {tab === undefined ? (
          <Overview {...props} />
        ) : tab === 'deploys' ? (
          <DeployList serviceId={service.id} />
        ) : tab === 'env-vars' ? (
          <>
            <Restart {...props} />
            <EnvVars app={service} project={project} />
          </>
        ) : tab === 'settings' ? (
          <Settings {...props} />
        ) : (
          <Empty>There is nothing at this address.</Empty>
        )}
      </Screen>
    </div>
  )
}

const placeOf = ({ service, project }: Props) => ({
  team_id: project.team_id,
  project_id: project.id,
  environment_id: service.environment_id,
})

function Overview(props: Props) {
  const { service, newest } = props
  const { busy } = stateOf(service, newest)
  const template = useTemplate(templateOf(service))
  const runs = Boolean(service.live_deploy_id)
  const failed = newest?.state === 'failed' && newest.id !== service.live_deploy_id
  const next = template.data?.version
  const newer = runs && next !== undefined && next !== service.version
  return (
    <>
      {failed && (
        <Panel>
          <p className="font-medium">
            {runs ? 'The last update did not work' : 'The installation did not work'}
          </p>
          {newest.reason && (
            <p className="mt-2 wrap-anywhere whitespace-pre-wrap text-failed">{newest.reason}</p>
          )}
          {runs && !busy && (
            <p className="mt-2 text-muted">The version before runs again, with its data.</p>
          )}
          <Link
            to="/deploys/$deployId"
            params={{ deployId: newest.id }}
            className="mt-2 inline-block underline"
          >
            Open the log
          </Link>
        </Panel>
      )}
      <Panel>
        <dl className="grid gap-x-6 gap-y-3 sm:grid-cols-[10rem_1fr]">
          {service.url && (
            <>
              <dt className="text-muted">Address</dt>
              <dd className="min-w-0 break-all">
                {runs ? (
                  <a href={service.url} target="_blank" rel="noreferrer" className="underline">
                    {service.url}
                  </a>
                ) : (
                  `${service.url} (when it runs)`
                )}
              </dd>
            </>
          )}
          <dt className="text-muted">Service</dt>
          <dd>{template.data?.name ?? templateOf(service)}</dd>
          <dt className="text-muted">Version</dt>
          <dd>{service.version ?? 'Not installed yet'}</dd>
        </dl>
      </Panel>
      {!busy && runs && <Power {...props} />}
      {!busy && !runs && (
        <Start {...props} action="Try again" text="Podnest starts it once more." />
      )}
      {!busy && newer && (
        <Start
          {...props}
          action={`Update to ${next}`}
          text={`Version ${next} is tested and ready.`}
        />
      )}
    </>
  )
}

/** Stop, start and restart without a new version. */
function Power(props: Props) {
  const { service } = props
  const [asking, setAsking] = useState<'stop' | 'restart'>()
  const can = useCan()
  const refresh = useRefresh()
  const place = placeOf(props)
  const done = {
    onSuccess: async () => {
      setAsking(undefined)
      await refresh()
    },
  }
  const start = api.useMutation('post', '/services/{id}/start', done)
  const stop = api.useMutation('post', '/services/{id}/stop', done)
  const restart = api.useMutation('post', '/services/{id}/restart', done)
  const path = { params: { path: { id: service.id } } }
  const stopped = isStopped(service)
  const chosen = asking === 'stop' ? stop : restart
  return (
    <div className="flex flex-col items-start gap-3">
      <div className="flex flex-wrap gap-2">
        {stopped && can('services.update', place) && (
          <Button disabled={start.isPending} onClick={() => start.mutate(path)}>
            Start
          </Button>
        )}
        {!stopped && can('services.restart', place) && (
          <Button look="plain" onClick={() => setAsking('restart')}>
            Restart
          </Button>
        )}
        {!stopped && can('services.update', place) && (
          <Button look="plain" onClick={() => setAsking('stop')}>
            Stop
          </Button>
        )}
      </div>
      <Problem error={start.error} />
      {asking && (
        <Confirm
          title={`${asking === 'stop' ? 'Stop' : 'Restart'} ${service.name}?`}
          action={asking === 'stop' ? 'Stop service' : 'Restart service'}
          pending={chosen.isPending}
          error={chosen.error}
          onConfirm={() => chosen.mutate(path)}
          close={() => {
            chosen.reset()
            setAsking(undefined)
          }}
        >
          <p>
            {asking === 'stop'
              ? 'Its address no longer answers until someone starts it again. Its data stays.'
              : 'It does not answer for a moment.'}
          </p>
        </Confirm>
      )}
    </div>
  )
}

const Restart = (props: Props) =>
  props.service.live_deploy_id && !stateOf(props.service, props.newest).busy ? (
    <Start
      {...props}
      action="Start with these env vars"
      text="Changes here are used after the next start."
    />
  ) : null

/** An update, a second try, or a start with changed env vars. The API has one route for all. */
function Start({ action, text, ...props }: Props & { action: string; text: string }) {
  const { service } = props
  const [asking, setAsking] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const start = api.useMutation('post', '/services/{id}/update', {
    onSuccess: async () => {
      setAsking(false)
      await refresh()
    },
  })
  if (!can('services.update', placeOf(props))) return null
  const go = () => start.mutate({ params: { path: { id: service.id } } })
  const runs = Boolean(service.live_deploy_id)
  return (
    <div className="flex flex-col items-start gap-3">
      <p className="text-muted">{text}</p>
      <Button disabled={start.isPending} onClick={() => (runs ? setAsking(true) : go())}>
        {action}
      </Button>
      {!asking && <Problem error={start.error} />}
      {asking && (
        <Confirm
          title={`${action}: ${service.name}?`}
          action={action}
          pending={start.isPending}
          error={start.error}
          onConfirm={go}
          close={() => {
            setAsking(false)
            start.reset()
          }}
        >
          <p>
            It is offline while its data is copied and it starts again. If that does not work, the
            version you have now comes back with its data.
          </p>
        </Confirm>
      )}
    </div>
  )
}

function Settings(props: Props) {
  const can = useCan()
  const place = placeOf(props)
  const { service } = props
  return (
    <>
      <Rename key={service.name} service={service} may={can('services.update', place)} />
      {can('services.delete', place) && <Delete service={service} />}
    </>
  )
}

function Rename({ service, may }: { service: Service; may: boolean }) {
  const refresh = useRefresh()
  const save = api.useMutation('patch', '/services/{id}', {
    onSuccess: async (answer) => {
      offerUndo('Saved.', answer)
      await refresh()
    },
  })
  return (
    <form
      className="flex max-w-lg flex-col items-start gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const name = String(new FormData(event.currentTarget).get('name'))
        save.mutate({ params: { path: { id: service.id } }, body: { name } })
      }}
    >
      <Field
        label="Name"
        name="name"
        required
        disabled={!may}
        defaultValue={service.name}
        hint="Its address stays the same."
        error={save.error}
      />
      <Problem error={save.error} fields={['name']} />
      {may && (
        <Button type="submit" disabled={save.isPending}>
          Save
        </Button>
      )}
    </form>
  )
}

function Delete({ service }: { service: Service }) {
  const [asking, setAsking] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/services/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${service.name} was deleted.`, answer)
      // First away from here, because this page is gone when it is read again.
      await navigate({ to: `/projects/${service.project_id}` })
      await refresh()
    },
  })
  return (
    <section aria-labelledby="delete" className="flex flex-col items-start gap-3">
      <h2 id="delete" className="font-medium">
        Delete this service
      </h2>
      <p className="text-muted">It stops, and its address no longer answers.</p>
      <Button look="plain" onClick={() => setAsking(true)}>
        Delete service
      </Button>
      {asking && (
        <Confirm
          title={`Delete the service ${service.name}?`}
          action="Delete service"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: service.id } } })}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>It stops, and its address no longer answers. You can bring it back for 7 days.</p>
        </Confirm>
      )}
    </section>
  )
}
