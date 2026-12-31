import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router'
import { type ReactNode, useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { ComposeService, Deploy, Project, Service } from '../../api/schema'
import { Button, Empty, Load, Panel, Problem, Screen } from '../../ui'
import { Status } from '../../ui/Status'
import { Confirm } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useStartDeploy } from '../deploys/parts'
import { isRunning, statusOf } from '../deploys/words'
import { LiveLog } from '../logs/LiveLog'
import { useRefresh } from '../projects/data'
import { sourceName } from '../projects/source'
import { appTabs, TabLinks, Trail } from '../projects/tabs'
import { settingsOf } from './form'
import Settings from './Settings'
import { partOf } from './words'

/** Tabs of apps that work for a project too, if their area is there. */
const SHARED = ['deploys', 'env-vars', 'domains', 'files', 'terminal']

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
function useNow(service: Service) {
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
  const { newest, parts } = useNow(service)
  const other = shared.find(({ path }) => path === tab)
  const props = { service, project, newest, parts: parts.data?.items }
  return (
    <div>
      <Trail
        steps={[
          { to: '/projects', title: 'Projects' },
          { to: `/projects/${project.id}`, title: project.name },
        ]}
      />
      <Screen title={service.name} actions={<Actions {...props} />}>
        <TabLinks base={`/compose/${service.id}`} first="Overview" tabs={tabs} />
        {tab === undefined ? (
          <>
            <Load query={parts}>{() => <Overview {...props} />}</Load>
            {service.live_deploy_id && <Power {...props} />}
          </>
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

function Actions(props: Props) {
  const { service, parts } = props
  const can = useCan()
  const deploy = useStartDeploy()
  const page = parts?.find(({ url }) => url)?.url
  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      <Problem error={deploy.error} />
      {page && (
        <a
          href={page}
          target="_blank"
          rel="noreferrer"
          className="rounded-sm border border-line-strong px-3 py-1.5 font-medium"
        >
          Visit
        </a>
      )}
      {can('deploys.create', placeOf(props)) && (
        <Button
          disabled={deploy.isPending}
          onClick={() => deploy.mutate({ params: { path: { id: service.id } }, body: {} })}
        >
          Deploy
        </Button>
      )}
    </div>
  )
}

function Overview({ service, newest, parts = [] }: Props) {
  const { source, live_deploy_id } = service
  const inGit = source?.kind === 'git' || source?.kind === 'github'
  const noPage = live_deploy_id && service.url && !parts.some(({ url }) => url)
  return (
    <>
      <Panel>
        <dl className="grid gap-x-6 gap-y-3 sm:grid-cols-[10rem_1fr]">
          <Item title="Compose file">
            <span className="break-all">{inGit ? sourceName(source) : 'Pasted in'}</span>
          </Item>
          {source?.branch && <Item title="Branch">{source.branch}</Item>}
          <Item title="Newest deploy">
            {newest ? (
              <div className="flex flex-col items-start gap-1">
                <p className="flex flex-wrap items-center gap-3">
                  <Status look={statusOf(newest).look}>{statusOf(newest).word}</Status>
                  <Link
                    to="/deploys/$deployId"
                    params={{ deployId: newest.id }}
                    className="underline"
                  >
                    Number {newest.number}
                  </Link>
                </p>
                {newest.reason && (
                  <p className="wrap-anywhere whitespace-pre-wrap text-muted">{newest.reason}</p>
                )}
              </div>
            ) : (
              'Not deployed yet'
            )}
          </Item>
        </dl>
      </Panel>
      <section aria-labelledby="services" className="flex flex-col gap-3">
        <h2 id="services" className="font-medium">
          Services
        </h2>
        {parts.length === 0 ? (
          <Empty>They are known after the first deploy.</Empty>
        ) : (
          <ul className="divide-y divide-line rounded-md border border-line bg-panel">
            {parts.map((part) => (
              <Part key={part.name} service={service} part={part} />
            ))}
          </ul>
        )}
        {noPage && (
          <p className="text-muted">
            It has no page for visitors, because the file does not say which service is the website.{' '}
            <Link to={`/compose/${service.id}/settings`} className="underline">
              Choose one in its settings
            </Link>
          </p>
        )}
      </section>
    </>
  )
}

function Item({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="contents">
      <dt className="text-muted">{title}</dt>
      <dd className="min-w-0">{children}</dd>
    </div>
  )
}

const COLORS = {
  live: 'text-live',
  building: 'text-building',
  failed: 'text-failed',
  asleep: 'text-asleep',
}

function Part({ service, part }: { service: Service; part: ComposeService }) {
  const { word, look } = partOf(part)
  return (
    <li className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3">
      <span className="min-w-0 font-medium break-words">{part.name}</span>
      <span className={COLORS[look]}>{word}</span>
      {part.url && (
        <a href={part.url} target="_blank" rel="noreferrer" className="min-w-0 break-all underline">
          {part.url}
        </a>
      )}
      <Link
        to={`/compose/${service.id}/logs`}
        search={{ service: part.name } as never}
        aria-label={`Log of ${part.name}`}
        className="ml-auto underline"
      >
        Log
      </Link>
    </li>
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
    <div className="flex flex-col items-start gap-3">
      {stopped && <p>It is stopped. Its data is still there.</p>}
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
