import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router'
import { Rocket } from 'lucide-react'
import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { ComposeService, Deploy, Project, Service } from '../../api/schema'
import { Button, buttonLook, Empty, Load, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { useStartDeploy } from '../deploys/parts'
import { ago, isRunning, lasted, statusOf, summaryOf } from '../deploys/words'
import { LiveLog } from '../logs/LiveLog'
import { useRefresh } from '../projects/data'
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
          { to: `/projects/${project.id}`, title: project.name },
        ]}
      />
      <Screen
        title={service.name}
        icon={<Tile size="large" of={['compose']} />}
        status={<Status look={look}>{word}</Status>}
        about={<About service={service} />}
        actions={<Actions {...props} />}
      >
        <TabLinks base={`/compose/${service.id}`} first="Overview" tabs={tabs} />
        {tab === undefined ? (
          <Load query={parts}>{() => <Overview {...props} />}</Load>
        ) : tab === 'logs' ? (
          <Load query={parts}>{({ items }) => <Logs service={service} parts={items} />}</Load>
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

/** Where its file comes from. */
function About({ service: { source } }: { service: Service }) {
  const inGit = source?.kind === 'git' || source?.kind === 'github'
  return (
    <>
      Docker Compose · {inGit ? sourceName(source) : 'Pasted in'}
      {inGit && source.branch && ` · ${source.branch}`}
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
    cell: ({ url }) =>
      url ? (
        <a
          href={url}
          target="_blank"
          rel="noreferrer"
          className="font-mono wrap-anywhere hover:underline"
        >
          {url.replace(/^https?:\/\//, '')}
        </a>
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
          actions={logLinkOf(service.id)}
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
    </>
  )
}

/** The newest one, with the way to its log. A failed one says why. */
function Newest({ deploy }: { deploy: Deploy }) {
  const { word, look } = statusOf(deploy)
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
      {deploy.reason && (
        <p className="border-t border-line px-5 py-3 wrap-anywhere whitespace-pre-wrap text-muted">
          {deploy.reason}
        </p>
      )}
    </div>
  )
}

/** One log at a time, because each service writes its own. */
function Logs({ service, parts }: { service: Service; parts: ComposeService[] }) {
  const { service: asked } = useSearch({ strict: false }) as { service?: unknown }
  const navigate = useNavigate()
  if (parts.length === 0) return <Empty>There is no log before the first deploy.</Empty>
  // The website is what people look for first.
  const usual = parts.find(({ url }) => url) ?? parts[0]!
  const chosen = parts.find(({ name }) => name === asked) ?? usual
  return (
    <div className="flex flex-col gap-4">
      <div className="self-start">
        <Select
          label="Service"
          value={chosen.name}
          onChange={(event) =>
            navigate({
              to: `/compose/${service.id}/logs`,
              search: { service: event.target.value } as never,
              replace: true,
            })
          }
        >
          {parts.map(({ name }) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
        </Select>
      </div>
      <LiveLog
        of={{ service: service.id, part: chosen.name }}
        name={`${service.slug}-${chosen.name}`}
      />
    </div>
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
