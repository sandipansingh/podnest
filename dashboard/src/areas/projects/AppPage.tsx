import { useQuery } from '@tanstack/react-query'
import { Link, Navigate, useParams } from '@tanstack/react-router'
import {
  CirclePause,
  CodeXml,
  ExternalLink,
  Gauge,
  GitBranch,
  Globe,
  Layers,
  type LucideIcon,
  Package,
  Rocket,
  Server,
} from 'lucide-react'
import { type ReactNode, useEffect } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { AppSettings, Project, Service } from '../../api/schema'
import { Button, buttonLook, Empty, Load, Problem, Screen } from '../../ui'
import { Status } from '../../ui/Status'
import { AppTile } from '../notes/AppTile'
import { Note } from '../notes/Note'
import { LOCAL_SERVER } from '../domains/tunnel'
import { AppPower } from '../deploys/AppPower'
import { useStartDeploy } from '../deploys/parts'
import { isRunning } from '../deploys/words'
import { domainsOf } from '../domains/data'
import { marksOf, shortOf } from '../map/more'
import { PanelDeploys } from '../map/PanelDeploys'
import { PendingChanges } from '../pending-changes/PendingChanges'
import { useEnvironments, useRefresh } from './data'
import { NoAddress, reachOf } from './Reach'
import { useRunsOn } from './runs-on'
import { sourceName } from './source'
import { appTabs, TabLinks, Trail } from './tabs'
import { addressOf } from './visit'
import { stateOfApp } from './words'

export default function AppPage() {
  const { projectId = '', serviceId = '', tab } = useParams({ strict: false })
  const app = api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id: serviceId } } },
    { refetchInterval: 10_000 },
  )
  const project = api.useQuery('get', '/projects/{id}', { params: { path: { id: projectId } } })
  return (
    <Load query={project}>
      {(inside) => (
        <Load query={app}>
          {(found) =>
            // Lists of deploys and domains lead here for every kind.
            found.kind === 'compose' ? (
              <Navigate to={`/compose/${found.id}${tab ? `/${tab}` : ''}`} replace />
            ) : found.kind === 'template' ? (
              <Navigate to={`/templates/installed/${found.id}${tab ? `/${tab}` : ''}`} replace />
            ) : found.kind === 'app' && found.project_id === inside.id ? (
              <Page app={found} project={inside} />
            ) : (
              <Empty>This app is not in {inside.name}.</Empty>
            )
          }
        </Load>
      )}
    </Load>
  )
}

/** Only the newest one. It is read often while it is not over. */
function useNewestDeploy(service_id: string) {
  return api.useQuery(
    'get',
    '/deploys',
    { params: { query: { service_id, limit: 1 } } },
    {
      refetchInterval: ({ state }) => {
        const newest = state.data?.items[0]
        return newest && isRunning(newest) ? 2_000 : 10_000
      },
    },
  )
}

function Page({ app, project }: { app: Service; project: Project }) {
  const { tab: path } = useParams({ strict: false })
  const base = `/projects/${project.id}/apps/${app.id}`
  // The app itself is read less often than its newest deploy, so its address would come late.
  const deploys = useNewestDeploy(app.id)
  const newest = deploys.data?.items[0]
  const wentLive = newest?.live === true && newest.id !== app.live_deploy_id
  const refresh = useRefresh()
  useEffect(() => {
    if (wentLive) void refresh()
  }, [wentLive, refresh])
  const start = useStartDeploy()
  const can = useCan()
  const place = { ...app, team_id: project.team_id }
  const state = stateOfApp(app, newest)
  const domains = useQuery({ ...domainsOf(app.id), enabled: can('domains.read', place) })
  const address = addressOf(app, domains.data?.items)
  const tab = appTabs.find((one) => one.path === path)
  return (
    <div>
      <Trail
        steps={[
          { to: '/projects', title: 'Projects' },
          {
            to: `/projects/${project.id}`,
            title: project.name,
            search: { environment: app.environment_id },
          },
        ]}
      />
      <Screen
        title={app.name}
        icon={<AppTile id={app.id} size="large" of={marksOf(app)} />}
        status={deploys.data && <Status look={state.look}>{state.word}</Status>}
        about={<About app={app} address={address} />}
        actions={
          <>
            <AppPower app={app} project={project} />
            {address && app.live_deploy_id && (
              <a href={address} target="_blank" rel="noreferrer" className={buttonLook('plain')}>
                <ExternalLink size={16} />
                Visit
              </a>
            )}
            {can('deploys.create', place) && app.source && (
              <Button
                look="go"
                disabled={start.isPending}
                onClick={() => start.mutate({ params: { path: { id: app.id } }, body: {} })}
              >
                <Rocket size={16} />
                Deploy
              </Button>
            )}
          </>
        }
      >
        <Problem error={start.error} />
        <Note app={app} team_id={project.team_id} />
        <TabLinks
          base={base}
          first="Overview"
          tabs={appTabs.filter(({ fits }) => fits?.(app) ?? true)}
        />
        <PendingChanges app={app} project={project} base={base} />
        {path === undefined ? (
          <Overview app={app} address={address} project={project} base={base} />
        ) : tab ? (
          <tab.Component app={app} project={project} />
        ) : (
          <Empty>There is nothing at this address.</Empty>
        )}
      </Screen>
    </div>
  )
}

/** Where its code is. On a phone the facts are far below, so there it is the address. */
function About({ app, address }: { app: Service; address: string | null }) {
  const source = shortOf(sourceName(app.source))
  if (!address || !app.live_deploy_id || app.stopped) return source
  return (
    <>
      <span className="max-lg:hidden">{source}</span>
      <a href={address} target="_blank" rel="noreferrer" className="hover:underline lg:hidden">
        {hostOf(address)}
      </a>
    </>
  )
}

type OverviewProps = { app: Service; address: string | null; project: Project; base: string }

/** The deploys at the left, and what the app is at the right. */
function Overview({ app, address, project, base }: OverviewProps) {
  return (
    <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1fr)_22rem]">
      <PanelDeploys app={app} />
      <Details app={app} address={address} project={project} base={base} />
    </div>
  )
}

function Details({ app, address, project, base }: OverviewProps) {
  const environments = useEnvironments(project.id)
  const environment = environments.data?.find(({ id }) => id === app.environment_id)
  const server = useRunsOn(app.server_id)
  const { source } = app
  const { memory_mb, cpu_milli } = app.settings as AppSettings
  return (
    <section aria-label="Details" className="rounded-lg border border-line bg-panel">
      <dl className="divide-y divide-line">
        {reachOf(app) !== 'public' && (
          <Item icon={Globe} title="Address">
            <NoAddress app={app} />
          </Item>
        )}
        {reachOf(app) === 'public' && !address && app.server_id !== LOCAL_SERVER && (
          <Item icon={Globe} title="Address">
            <Link to={`${base}/domains`} className="hover:underline">
              Only its own domains
            </Link>
            <p className="text-muted">It runs on another server, so Podnest gives it no address.</p>
          </Item>
        )}
        {address && (
          <Item icon={Globe} title="Address">
            {app.live_deploy_id && !app.stopped ? (
              <a
                href={address}
                target="_blank"
                rel="noreferrer"
                className="font-medium break-all hover:underline"
              >
                {hostOf(address)}
              </a>
            ) : (
              <>
                <span className="break-all">{hostOf(address)}</span>
                {!app.live_deploy_id && (
                  <p className="text-muted">It answers after the first deploy.</p>
                )}
              </>
            )}
          </Item>
        )}
        <Item
          icon={source?.kind === 'image' ? Package : CodeXml}
          title={source?.kind === 'image' ? 'Image' : 'Code'}
        >
          <span className="break-all">{sourceName(source)}</span>
          {source?.root_dir && <p className="text-muted">Folder {source.root_dir}</p>}
        </Item>
        {(source?.kind === 'github' || source?.kind === 'git') && (
          <Item icon={GitBranch} title="Branch">
            {source.branch ?? <span className="text-muted">The main one</span>}
          </Item>
        )}
        {app.auto_deploy_paused_at && (
          <Item icon={CirclePause} title="Automatic deploys">
            <Link to={`${base}/deploys`} className="hover:underline">
              Paused
            </Link>
          </Item>
        )}
        {environment && (
          <Item icon={Layers} title="Environment">
            {environment.name}
          </Item>
        )}
        {server && (
          <Item icon={Server} title="Server">
            <Link to={`/servers/${server.id}`} className="break-all hover:underline">
              {server.name}
            </Link>
          </Item>
        )}
        <Item icon={Gauge} title="Limits">
          {memory_mb} MB memory
          {cpu_milli ? `, ${cpu_milli / 1000} processor cores` : ', no processor limit'}
        </Item>
      </dl>
    </section>
  )
}

const hostOf = (url: string) => url.replace(/^https?:\/\//, '')

function Item(props: { icon: LucideIcon; title: string; children: ReactNode }) {
  const Icon = props.icon
  return (
    <div className="flex gap-3 px-5 py-3">
      <Icon size={16} className="mt-0.5 shrink-0 text-muted" />
      <div className="min-w-0">
        <dt className="text-[13px] text-muted">{props.title}</dt>
        <dd>{props.children}</dd>
      </div>
    </div>
  )
}
