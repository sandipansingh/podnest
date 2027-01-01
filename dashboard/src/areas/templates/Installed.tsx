import { Link, useNavigate, useParams } from '@tanstack/react-router'
import { ExternalLink, RotateCw, Square } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Deploy, Project, Service } from '../../api/schema'
import { Button, buttonLook, Empty, Field, Load, type Look, Problem, Screen } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { AppTile } from '../notes/AppTile'
import { Note } from '../notes/Note'
import { NoteAndIcon } from '../notes/NoteAndIcon'
import { Registries } from '../compose/StackFields'
import { ago, waitOf } from '../deploys/words'
import { PartLogs } from '../logs/PartLogs'
import { PanelDeploys } from '../map/PanelDeploys'
import EnvVars from '../projects/EnvVars'
import { useRefresh } from '../projects/data'
import { appTabs, TabLinks, Trail } from '../projects/tabs'
import { MoveServer } from '../servers/MoveServer'
import { useInstalled, useTemplate, useUpdatePlan } from './data'
import { markFor } from './marks'
import { Parts } from './Parts'
import {
  isOwn,
  isStopped,
  memoryOf,
  memoryText,
  registriesOf,
  stateOf,
  templateOf,
  titleOf,
  WHO_USES_THEM,
} from './words'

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

/** Tabs of apps that work for these services too. The others below are made for them. */
const SHARED = [
  'domains',
  'usage',
  'updates',
  'scheduled-jobs',
  'rules',
  'files',
  'terminal',
  'backups',
]

const shared = appTabs.filter(({ path }) => SHARED.includes(path))
const TABS = [
  ...shared,
  { path: 'logs', title: 'Logs', order: 20 },
  { path: 'env-vars', title: 'Env vars', order: 30 },
  { path: 'settings', title: 'Settings', order: 100 },
].toSorted((a, b) => a.order - b.order)

function Page(props: Props) {
  const { service, project, newest } = props
  const { tab } = useParams({ strict: false }) as { tab?: string }
  const { word, look } = stateOf(service, newest)
  const other = shared.find(({ path }) => path === tab)
  return (
    <div>
      <Trail
        steps={[
          { to: '/projects', title: 'Projects' },
          {
            to: `/projects/${project.id}`,
            title: project.name,
            search: { environment: service.environment_id },
          },
        ]}
      />
      <Screen
        title={service.name}
        icon={
          <AppTile
            id={service.id}
            size="large"
            mark={markFor(templateOf(service))}
            name={service.name}
          />
        }
        status={
          <Status look={look} announce="State of the service">
            {word}
          </Status>
        }
        about={<Address service={service} />}
        actions={<Actions {...props} />}
      >
        <div className="flex flex-wrap gap-2 empty:hidden md:hidden">
          <Extras {...props} />
        </div>
        <Note app={service} team_id={project.team_id} />
        <TabLinks base={`/templates/installed/${service.id}`} first="Overview" tabs={TABS} />
        {tab === undefined || tab === 'deploys' ? (
          <Overview {...props} />
        ) : tab === 'env-vars' ? (
          <>
            <Restart {...props} />
            <EnvVars app={service} project={project} />
          </>
        ) : tab === 'logs' ? (
          <Logs service={service} />
        ) : tab === 'settings' ? (
          <Settings {...props} />
        ) : other ? (
          <other.Component app={service} project={project} />
        ) : (
          <Empty>There is nothing at this address.</Empty>
        )}
      </Screen>
    </div>
  )
}

function Logs({ service }: { service: Service }) {
  const parts = api.useQuery('get', '/compose/{id}/services', {
    params: { path: { id: service.id } },
  })
  return (
    <Load query={parts}>
      {({ items }) => (
        <PartLogs service={service} parts={items} to={`/templates/installed/${service.id}/logs`} />
      )}
    </Load>
  )
}

const placeOf = ({ service, project }: Props) => ({
  team_id: project.team_id,
  project_id: project.id,
  environment_id: service.environment_id,
})

function Address({ service: { url, live_deploy_id } }: { service: Service }) {
  if (!url) return null
  const short = url.replace(/^https?:\/\//, '')
  return live_deploy_id ? (
    <a href={url} target="_blank" rel="noreferrer" className="hover:text-text hover:underline">
      {short}
    </a>
  ) : (
    <>{short} (when it runs)</>
  )
}

const hasUpdate = (service: Service, next: string | undefined) =>
  next !== undefined && next !== service.version

function Open({ service, look }: { service: Service; look: 'main' | 'plain' }) {
  if (!service.url || isStopped(service)) return null
  return (
    <a href={service.url} target="_blank" rel="noreferrer" className={buttonLook(look)}>
      <ExternalLink size={16} />
      Open
    </a>
  )
}

/** On a phone the bar only has room for one button, so the others are under the title. */
function Extras(props: Props) {
  const { service, newest } = props
  const next = useTemplate(templateOf(service)).data?.version
  if (stateOf(service, newest).busy || !service.live_deploy_id) return null
  return (
    <>
      <Power {...props} />
      {hasUpdate(service, next) && <Open service={service} look="plain" />}
    </>
  )
}

/** The buttons of the page. The most likely next step is the solid one. */
function Actions(props: Props) {
  const { service, newest } = props
  const next = useTemplate(templateOf(service)).data?.version
  if (stateOf(service, newest).busy) return null
  if (!service.live_deploy_id) return <Start {...props} action="Try again" look="go" />
  const newer = hasUpdate(service, next)
  return (
    <div className="flex items-center gap-2">
      <div className="flex gap-2 max-md:hidden">
        <Power {...props} />
      </div>
      <div className={newer ? 'max-md:hidden' : 'contents'}>
        <Open service={service} look={newer ? 'plain' : 'main'} />
      </div>
      {newer && (
        <Start
          {...props}
          action={`Update to ${next}`}
          look={isStopped(service) ? 'plain' : 'main'}
        />
      )}
    </div>
  )
}

function Overview(props: Props) {
  const { service, newest } = props
  const { busy } = stateOf(service, newest)
  const now = useNow()
  const template = useTemplate(templateOf(service)).data
  const runs = Boolean(service.live_deploy_id)
  const failed = newest?.state === 'failed' && newest.id !== service.live_deploy_id
  const next = template?.version
  // The list only knows the newest version, and an older one may have other parts.
  const parts = next === service.version ? template?.compose : undefined
  return (
    <>
      {newest && waitOf(newest) && (
        <p className="rounded-lg border border-building/35 bg-building/6 px-5 py-4 wrap-anywhere">
          {waitOf(newest)}.
        </p>
      )}
      {failed && (
        <div className="flex flex-wrap items-start justify-between gap-4 rounded-lg border border-failed/35 bg-failed/6 px-5 py-4">
          <div className="min-w-0">
            <p className="font-medium">
              {runs ? 'The last update did not work' : 'The installation did not work'}
            </p>
            {newest.reason && (
              <p className="mt-1 wrap-anywhere whitespace-pre-wrap text-failed">{newest.reason}</p>
            )}
            {runs && !busy && (
              <p className="mt-1 text-muted">The version before runs again, with its data.</p>
            )}
          </div>
          <Link
            to="/deploys/$deployId"
            params={{ deployId: newest.id }}
            className={buttonLook('plain')}
          >
            Open the log
          </Link>
        </div>
      )}
      <Facts
        facts={[
          { title: 'Service', value: template?.name ?? templateOf(service) },
          { title: 'Version', value: service.version ?? 'Not installed yet' },
          {
            title: template?.team_id ? 'Newest version' : 'Newest tested version',
            value: next ?? '–',
          },
          {
            title: 'Added',
            value: (
              <time
                dateTime={new Date(service.created_at).toISOString()}
                title={new Date(service.created_at).toLocaleString()}
              >
                {ago(service.created_at, now)}
              </time>
            ),
          },
        ]}
      />
      <div
        className={`grid items-start gap-6 ${parts ? 'lg:grid-cols-[minmax(0,1fr)_24rem]' : ''}`}
      >
        <Section title="Installs and updates">
          <PanelDeploys app={service} titleOf={(deploy) => titleOf(deploy, service.version)} />
        </Section>
        {parts && <Parts compose={parts} />}
      </div>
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
    <>
      <Problem error={start.error} />
      {stopped && can('services.update', place) && (
        <Button look="go" disabled={start.isPending} onClick={() => start.mutate(path)}>
          Start
        </Button>
      )}
      {!stopped && can('services.restart', place) && (
        <Button look="warn-soft" onClick={() => setAsking('restart')}>
          <RotateCw size={16} />
          Restart
        </Button>
      )}
      {!stopped && can('services.update', place) && (
        <Button look="warn-soft" onClick={() => setAsking('stop')}>
          <Square size={16} />
          Stop
        </Button>
      )}
      {asking && (
        <Confirm
          look="warn"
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
    </>
  )
}

const Restart = (props: Props) =>
  props.service.live_deploy_id && !stateOf(props.service, props.newest).busy ? (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-line bg-panel px-4 py-3">
      <p className="text-muted">Changes here are used after the next start.</p>
      <Start {...props} action="Start with these env vars" look="go-soft" />
    </div>
  ) : null

/** Podnest tested what is in its list, but not what a team wrote. So this says what will run. */
function WhatItBrings({ plan }: { plan: ReturnType<typeof useUpdatePlan> }) {
  if (!plan.data)
    return plan.error ? <Problem error={plan.error} /> : <p>Reading what it brings.</p>
  const { images = {}, open_ports } = plan.data
  return (
    <>
      <p>Your team wrote this version, and Podnest has not tested it. It runs:</p>
      <ul aria-label="Images" className="flex flex-col gap-1 font-mono text-text">
        {Object.entries(images).map(([name, image]) => (
          <li key={name} className="wrap-anywhere">
            {name}: {image}
          </li>
        ))}
      </ul>
      {open_ports && <p>It opens ports on the server that anyone can reach.</p>}
    </>
  )
}

/** A new version can have other limits. Nobody should learn that from a full server. */
function MemoryOfNext({ plan }: { plan: ReturnType<typeof useUpdatePlan> }) {
  const { total_memory_mb: next, memory_before: now, too_little_memory } = plan.data ?? {}
  return (
    <>
      {next && now && next !== now && (
        <p>
          All its containers together may use up to {memoryText(next)} of memory. Now it is{' '}
          {memoryText(now)}.
        </p>
      )}
      {too_little_memory && (
        <p>The server has too little memory free for it. It and other apps there may stop.</p>
      )}
    </>
  )
}

/** An update, a second try, or a start with changed env vars. The API has one route for all. */
function Start(own: Props & { action: string; look?: Look }) {
  const { action, look = 'main', ...props } = own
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
  const ours = isOwn(templateOf(service))
  const plan = useUpdatePlan(service.id)
  if (!can('services.update', placeOf(props))) return null
  const go = () => start.mutate({ params: { path: { id: service.id } } })
  const runs = Boolean(service.live_deploy_id)
  return (
    <>
      <Button
        look={look}
        disabled={start.isPending}
        onClick={() => {
          if (runs || ours) plan.mutate()
          if (runs || ours) setAsking(true)
          else go()
        }}
      >
        {action}
      </Button>
      {!asking && <Problem error={start.error} />}
      {asking && (
        <Confirm
          look="warn"
          title={`${action}: ${service.name}?`}
          action={action}
          // If the plan of a tested one cannot be read, the update itself says why.
          pending={start.isPending || plan.isPending || (ours && !plan.isSuccess)}
          error={start.error}
          onConfirm={go}
          close={() => {
            setAsking(false)
            start.reset()
          }}
        >
          {runs && (
            <p>
              It is offline while its data is copied and it starts again. If that does not work, the
              version you have now comes back with its data.
            </p>
          )}
          {ours && <WhatItBrings plan={plan} />}
          <MemoryOfNext plan={plan} />
        </Confirm>
      )}
    </>
  )
}

function Settings(props: Props) {
  const can = useCan()
  const place = placeOf(props)
  const { service, project, newest } = props
  const may = can('services.update', place)
  return (
    <>
      <Rename key={service.name} service={service} may={may} />
      <NoteAndIcon
        app={service}
        team_id={project.team_id}
        tile={{ mark: markFor(templateOf(service)), name: service.name }}
      />
      <PrivateImages
        // New values from the server, for example after an undo, start the form again.
        key={registriesOf(service).join()}
        service={service}
        teamId={project.team_id}
        may={may}
      />
      <Memory key={memoryOf(service) ?? 'template'} service={service} may={may} />
      {!stateOf(service, newest).busy && <MoveServer service={service} team_id={project.team_id} />}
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
      className="flex max-w-120 flex-col gap-4 rounded-lg border border-line bg-panel p-5"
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
        <Button type="submit" look="plain" className="self-start" disabled={save.isPending}>
          Save
        </Button>
      )}
    </form>
  )
}

function Memory({ service, may }: { service: Service; may: boolean }) {
  const refresh = useRefresh()
  const save = api.useMutation('put', '/services/{id}/memory', {
    onSuccess: async (answer) => {
      offerUndo('Saved. The next version that starts uses it.', answer)
      await refresh()
    },
  })
  return (
    <form
      className="flex max-w-120 flex-col gap-4 rounded-lg border border-line bg-panel p-5"
      onSubmit={(event) => {
        event.preventDefault()
        const typed = String(new FormData(event.currentTarget).get('memory_mb'))
        const memory_mb = typed === '' ? null : Number(typed)
        save.mutate({ params: { path: { id: service.id } }, body: { memory_mb } })
      }}
    >
      <Field
        label="Memory in MB for each container"
        name="memory_mb"
        type="number"
        min={16}
        disabled={!may}
        defaultValue={memoryOf(service) ?? ''}
        placeholder="1024"
        hint="Raise it if the service stops because it needs more. Empty means the usual amount. A container with a higher limit in the template keeps that one."
        error={save.error}
      />
      <Problem error={save.error} fields={['memory_mb']} />
      {may && (
        <Button type="submit" look="plain" className="self-start" disabled={save.isPending}>
          Save memory
        </Button>
      )}
    </form>
  )
}

type PrivateImagesProps = { service: Service; teamId: string; may: boolean }

function PrivateImages({ service, teamId, may }: PrivateImagesProps) {
  const [chosen, setChosen] = useState(() => registriesOf(service))
  const refresh = useRefresh()
  const save = api.useMutation('put', '/services/{id}/registries', {
    onSuccess: async (answer) => {
      offerUndo('Saved. The next version that starts uses it.', answer)
      await refresh()
    },
  })
  return (
    <form
      className="max-w-120 rounded-lg border border-line bg-panel p-5"
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({ params: { path: { id: service.id } }, body: { registries: chosen } })
      }}
    >
      <fieldset disabled={!may} className="flex flex-col gap-4">
        <Registries teamId={teamId} chosen={chosen} change={setChosen} who={WHO_USES_THEM} />
        <Problem error={save.error} />
        {may && (
          <Button type="submit" look="plain" className="self-start" disabled={save.isPending}>
            Save registries
          </Button>
        )}
      </fieldset>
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
      await navigate({
        to: `/projects/${service.project_id}`,
        search: { environment: service.environment_id },
      })
      await refresh()
    },
  })
  return (
    <section
      aria-labelledby="delete"
      className="flex max-w-120 flex-col items-start gap-3 rounded-lg border border-line bg-panel p-5"
    >
      <div>
        <h2 id="delete" className="font-medium">
          Delete this service
        </h2>
        <p className="text-muted">It stops, and its address no longer answers.</p>
      </div>
      <Button look="danger" onClick={() => setAsking(true)}>
        Delete service
      </Button>
      {asking && (
        <Confirm
          look="danger"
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
