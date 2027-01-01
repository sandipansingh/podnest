import { Link, useParams } from '@tanstack/react-router'
import { Rocket } from 'lucide-react'
import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { ComposeService, ComposeVolume, Deploy, Project, Service } from '../../api/schema'
import { Button, buttonLook, Empty, Load, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { AppTile } from '../notes/AppTile'
import { Note } from '../notes/Note'
import { useStartDeploy } from '../deploys/parts'
import { ago, isRunning, lasted, statusOf, summaryOf, waitOf } from '../deploys/words'
import { PartLogs } from '../logs/PartLogs'
import { PendingChanges } from '../pending-changes/PendingChanges'
import { useRefresh } from '../projects/data'
import { useRunsOn } from '../projects/runs-on'
import { sourceName } from '../projects/source'
import { appTabs, TabLinks, Trail } from '../projects/tabs'
import { settingsOf } from './form'
import Settings from './Settings'
import { partOf, stateOf } from './words'

/** Tabs of apps that work for a project too, if their area is there. */
const SHARED = [
  'deploys',
  'env-vars',
  'domains',
  'scheduled-jobs',
  'rules',
  'files',
  'backups',
  'terminal',
  'usage',
  'previews',
]

const shared = appTabs.filter(({ path }) => SHARED.includes(path))
const tabs = [
  ...shared,
  { path: 'logs', title: 'Logs', order: 20 },
  { path: 'settings', title: 'Settings', order: 100 },
].toSorted((a, b) => a.order - b.order)

/** While something moves, and otherwise. */
const SOON = 2_000
const LATER = 5_000

export default function ComposePage() {
  const { serviceId = '' } = useParams({ strict: false }) as { serviceId?: string }
  const service = api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id: serviceId } } },
    { refetchInterval: LATER },
  )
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
        found.kind === 'compose' ? (
          <Load query={project}>{(inside) => <Page service={found} project={inside} />}</Load>
        ) : (
          <Empty>This is not a Compose project.</Empty>
        )
      }
    </Load>
  )
}

type Props = {
  service: Service
  project: Project
  newest: Deploy | undefined
  /** Empty until they are read. */
  parts: ComposeService[] | undefined
}

/** The newest deploy and what each service does. Both are read often while something moves. */
function useWhatRuns(service: Service) {
  const newest = api.useQuery(
    'get',
    '/deploys',
    { params: { query: { service_id: service.id, limit: 1 } } },
    {
      refetchInterval: ({ state }) => {
        const deploy = state.data?.items[0]
        return deploy && isRunning(deploy) ? SOON : LATER
      },
    },
  )
  const deploy = newest.data?.items[0]
  const parts = api.useQuery(
    'get',
    '/compose/{id}/services',
    { params: { path: { id: service.id } } },
    { refetchInterval: deploy && isRunning(deploy) ? SOON : LATER },
  )
  // The service itself is read less often, so what is live would come late.
  const wentLive = deploy?.live === true && deploy.id !== service.live_deploy_id
  const refresh = useRefresh()
  useEffect(() => {
    if (wentLive) void refresh()
  }, [wentLive, refresh])
  return { newest: deploy, parts }
}

function Page({ service, project }: { service: Service; project: Project }) {
  const { tab } = useParams({ strict: false }) as { tab?: string }
  const { newest, parts } = useWhatRuns(service)
  const other = shared.find(({ path }) => path === tab)
  const props = { service, project, newest, parts: parts.data?.items }
  const { word, look } = stateOf(service, newest, props.parts ?? [])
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
        icon={<AppTile id={service.id} size="large" of={['compose']} />}
        status={<Status look={look}>{word}</Status>}
        about={<About service={service} />}
        actions={<Actions {...props} />}
      >
        <Note app={service} team_id={project.team_id} />
        <TabLinks base={`/compose/${service.id}`} first="Overview" tabs={tabs} />
        <PendingChanges app={service} project={project} base={`/compose/${service.id}`} />
        {tab === undefined ? (
          <Load query={parts}>{() => <Overview {...props} />}</Load>
        ) : tab === 'logs' ? (
          <Load query={parts}>
            {({ items }) => (
              <PartLogs service={service} parts={items} to={`/compose/${service.id}/logs`} />
            )}
          </Load>
        ) : tab === 'settings' ? (
          <Settings service={service} project={project} />
        ) : other ? (
          <other.Component app={service} project={project} />
        ) : (
          <Empty>There is nothing at this address.</Empty>
        )}
      </Screen>
    </div>
  )
}

const placeOf = ({ service, project }: { service: Service; project: Project }) => ({
  team_id: project.team_id,
  project_id: project.id,
  environment_id: service.environment_id,
})

/** Where its file comes from, and the server it runs on if there are several. */
function About({ service: { source, server_id } }: { service: Service }) {
  const server = useRunsOn(server_id)
  const inGit = source?.kind === 'git' || source?.kind === 'github'
  return (
    <>
      Docker Compose · {inGit ? sourceName(source) : 'Pasted in'}
      {inGit && source.branch && ` · ${source.branch}`}
      {server && (
        <>
          {' · Server '}
          <Link to={`/servers/${server.id}`} className="break-all hover:underline">
            {server.name}
          </Link>
        </>
      )}
    </>
  )
}

function Actions(props: Props) {
  const { service, parts } = props
  const can = useCan()
  const deploy = useStartDeploy()
  const page = parts?.find(({ url }) => url)?.url
  return (
    <>
      <Problem error={deploy.error} />
      {page && (
        <a href={page} target="_blank" rel="noreferrer" className={buttonLook('plain')}>
          Visit
        </a>
      )}
      {can('deploys.create', placeOf(props)) && (
        <Button
          look="go"
          disabled={deploy.isPending}
          onClick={() => deploy.mutate({ params: { path: { id: service.id } }, body: {} })}
        >
          <Rocket size={16} />
          Deploy
        </Button>
      )}
    </>
  )
}

const COLUMNS: Column<ComposeService>[] = [
  {
    title: 'Service',
    cell: ({ name }) => (
      <span className="flex items-center gap-3">
        <span className="max-md:hidden">
          <Tile size="small" />
        </span>
        <span className="min-w-16">{name}</span>
      </span>
    ),
  },
  {
    title: 'State',
    cell: (part) => (
      <Status quiet look={partOf(part).look}>
        {partOf(part).word}
      </Status>
    ),
  },
  {
    title: 'Address',
    wideOnly: true,
    cell: ({ url, more_urls = [] }) =>
      url ? (
        <span className="flex flex-col items-start gap-1">
          {[url, ...more_urls].map((page) => (
            <a
              key={page}
              href={page}
              target="_blank"
              rel="noreferrer"
              className="font-mono wrap-anywhere hover:underline"
            >
              {page.replace(/^https?:\/\//, '')}
            </a>
          ))}
        </span>
      ) : (
        <span className="text-muted">Only inside the project</span>
      ),
  },
]

const logLinkOf =
  (serviceId: string) =>
  ({ name }: ComposeService) => (
    <Link
      to={`/compose/${serviceId}/logs`}
      search={{ service: name } as never}
      aria-label={`Log of ${name}`}
      className={buttonLook('plain')}
    >
      Log
    </Link>
  )

function Overview(props: Props) {
  const { service, newest, parts = [] } = props
  const { live_deploy_id } = service
  const { stopped } = settingsOf(service)
  const noPage = live_deploy_id && service.url && !parts.some(({ url }) => url)
  return (
    <>
      <Section title="Newest deploy">
        {newest ? <Newest deploy={newest} /> : <Empty>Not deployed yet.</Empty>}
      </Section>
      <Section
        title="Services"
        about={stopped && live_deploy_id ? 'It is stopped. Its data is still there.' : undefined}
        actions={live_deploy_id && <Power {...props} />}
      >
        <Table
          label="Services"
          rows={parts}
          id={({ name }) => name}
          empty="They are known after the first deploy."
          columns={COLUMNS}
          actions={(part) => (
            <>
              {/* A copy such as web.2 restarts with the service that it is a copy of. */}
              {live_deploy_id && !stopped && !part.name.includes('.') && (
                <RestartPart
                  {...props}
                  name={part.name}
                  hasCopies={parts.some(({ name }) => name.startsWith(`${part.name}.`))}
                />
              )}
              {logLinkOf(service.id)(part)}
            </>
          )}
        />
        {noPage && (
          <p className="text-muted">
            It has no page for visitors, because the file does not say which service is the website.{' '}
            <Link to={`/compose/${service.id}/settings`} className="underline">
              Choose one in its settings
            </Link>
          </p>
        )}
      </Section>
      {live_deploy_id && <Volumes key={live_deploy_id} service={service} />}
    </>
  )
}

const VOLUMES: Column<ComposeVolume>[] = [
  { title: 'Volume', cell: ({ name }) => <span className="wrap-anywhere">{name}</span> },
  { title: 'Service', cell: ({ service }) => service },
  {
    title: 'Folder in the service',
    cell: ({ path, read_only }) => (
      <span className="font-mono wrap-anywhere">
        {path}
        {read_only && <span className="font-sans text-muted"> (only reads)</span>}
      </span>
    ),
  },
]

/** What keeps the data of the live version. Nothing stands here if it has no volumes. */
function Volumes({ service }: { service: Service }) {
  const params = { path: { id: service.id } }
  const volumes = api.useQuery('get', '/compose/{id}/volumes', { params })
  if (volumes.data?.items.length === 0) return null
  return (
    <Section title="Volumes" about="Their files stay when a service starts again or is deployed.">
      <Load query={volumes}>
        {({ items }) => (
          <Table
            label="Volumes"
            rows={items}
            id={(one) => `${one.name} ${one.service} ${one.path}`}
            empty="It has no volumes."
            columns={VOLUMES}
          />
        )}
      </Load>
    </Section>
  )
}

/** The newest one, with the way to its log. A failed one says why. */
function Newest({ deploy }: { deploy: Deploy }) {
  const { word, look } = statusOf(deploy)
  const says = waitOf(deploy) ?? deploy.reason
  const now = useNow(isRunning(deploy) ? 1_000 : 30_000)
  const took = lasted(deploy, now)
  const facts = [ago(deploy.created_at, now), took, deploy.commit_sha?.slice(0, 7)].filter(Boolean)
  return (
    <div className="rounded-lg border border-line bg-raised shadow-card">
      <div className="flex flex-wrap items-center gap-x-5 gap-y-3 px-5 py-4">
        <Status look={look}>{word}</Status>
        <div className="min-w-48 flex-1">
          <p className="font-medium wrap-anywhere">{summaryOf(deploy)}</p>
          <p className="text-muted" title={new Date(deploy.created_at).toLocaleString()}>
            Number {deploy.number} · {facts.join(' · ')}
          </p>
        </div>
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          className={buttonLook('plain')}
        >
          View log
        </Link>
      </div>
      {says && (
        <p className="border-t border-line px-5 py-3 wrap-anywhere whitespace-pre-wrap text-muted">
          {says}
        </p>
      )}
    </div>
  )
}

/** Restarts one service of the project, while the others keep running. */
function RestartPart(props: Props & { name: string; hasCopies: boolean }) {
  const { service, name, hasCopies } = props
  const [asking, setAsking] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const restart = api.useMutation('post', '/compose/{id}/services/{name}/restart', {
    onSuccess: async () => {
      setAsking(false)
      await refresh()
    },
  })
  if (!can('services.restart', placeOf(props))) return null
  return (
    <>
      <Button look="warn-soft" aria-label={`Restart ${name}`} onClick={() => setAsking(true)}>
        Restart
      </Button>
      {asking && (
        <Confirm
          look="warn"
          title={`Restart ${name}?`}
          action="Restart service"
          pending={restart.isPending}
          error={restart.error}
          onConfirm={() => restart.mutate({ params: { path: { id: service.id, name } } })}
          close={() => {
            restart.reset()
            setAsking(false)
          }}
        >
          <p>
            {hasCopies ? 'All its copies restart, so it' : 'It'} does not answer for a moment. The
            other services keep running.
          </p>
        </Confirm>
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
  const { stopped } = settingsOf(service)
  const chosen = asking === 'stop' ? stop : restart
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Problem error={start.error} />
      {stopped && can('services.update', place) && (
        <Button look="go-soft" disabled={start.isPending} onClick={() => start.mutate(path)}>
          Start
        </Button>
      )}
      {!stopped && can('services.restart', place) && (
        <Button look="warn-soft" onClick={() => setAsking('restart')}>
          Restart
        </Button>
      )}
      {!stopped && can('services.update', place) && (
        <Button look="warn-soft" onClick={() => setAsking('stop')}>
          Stop
        </Button>
      )}
      {asking && (
        <Confirm
          look="warn"
          title={`${asking === 'stop' ? 'Stop' : 'Restart'} ${service.name}?`}
          action={asking === 'stop' ? 'Stop project' : 'Restart project'}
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
              ? 'All its services stop, and its addresses no longer answer until someone starts it again. Its data stays.'
              : 'All its services start again. It does not answer for a moment.'}
          </p>
        </Confirm>
      )}
    </div>
  )
}
