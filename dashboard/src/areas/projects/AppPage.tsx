import { Link, Navigate, useNavigate, useParams } from '@tanstack/react-router'
import { type ReactNode, useEffect } from 'react'
import { pages } from '..'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Deploy, Project, Service } from '../../api/schema'
import { Button, Empty, Load, Panel, Problem, Screen } from '../../ui'
import { useRefresh } from './data'
import { sourceName } from './source'
import { appTabs, TabLinks, Trail } from './tabs'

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

const isRunning = ({ state }: Deploy) =>
  ['queued', 'building', 'starting', 'checking'].includes(state)

function Page({ app, project }: { app: Service; project: Project }) {
  const { tab: path } = useParams({ strict: false })
  const base = `/projects/${project.id}/apps/${app.id}`
  // The app itself is read less often than its newest deploy, so its address would come late.
  const newest = useNewestDeploy(app.id).data?.items[0]
  const wentLive = newest?.live === true && newest.id !== app.live_deploy_id
  const refresh = useRefresh()
  useEffect(() => {
    if (wentLive) void refresh()
  }, [wentLive, refresh])
  const tab = appTabs.find((one) => one.path === path)
  return (
    <div>
      <Trail
        steps={[
          { to: '/projects', title: 'Projects' },
          { to: `/projects/${project.id}`, title: project.name },
        ]}
      />
      <Screen title={app.name} actions={<Actions app={app} project={project} />}>
        <TabLinks base={base} first="Overview" tabs={appTabs} />
        {path === undefined ? (
          <Overview app={app} />
        ) : tab ? (
          <tab.Component app={app} project={project} />
        ) : (
          <Empty>There is nothing at this address.</Empty>
        )}
      </Screen>
    </div>
  )
}

function Actions({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const refresh = useRefresh()
  const navigate = useNavigate()
  const deploy = api.useMutation('post', '/services/{id}/deploys', {
    onSuccess: async (answer) => {
      if ('id' in answer) await navigate({ to: deployPage(answer.id) ?? '.' })
      await refresh()
    },
  })
  const place = {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: app.environment_id,
  }
  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      <Problem error={deploy.error} />
      {app.url && app.live_deploy_id && (
        <a
          href={app.url}
          target="_blank"
          rel="noreferrer"
          className="rounded-sm border border-line-strong px-3 py-1.5 font-medium"
        >
          Visit
        </a>
      )}
      {can('deploys.create', place) && app.source && (
        <Button
          disabled={deploy.isPending}
          onClick={() => deploy.mutate({ params: { path: { id: app.id } }, body: {} })}
        >
          Deploy
        </Button>
      )}
    </div>
  )
}

/** The page of one deploy, once the area for deploys has it. */
const deployPage = (id: string) =>
  pages.some((page) => page.path === '/deploys/$deployId') ? `/deploys/${id}` : undefined

function Overview({ app }: { app: Service }) {
  const deploys = useNewestDeploy(app.id)
  const { source } = app
  return (
    <Panel>
      <dl className="grid gap-x-6 gap-y-3 sm:grid-cols-[10rem_1fr]">
        {app.url && (
          <Item title="Address">
            {app.live_deploy_id ? (
              <a href={app.url} target="_blank" rel="noreferrer" className="break-all underline">
                {app.url}
              </a>
            ) : (
              <span className="break-all">{app.url} (after the first deploy)</span>
            )}
          </Item>
        )}
        <Item title="Code">
          <span className="break-all">{sourceName(source)}</span>
        </Item>
        {source?.branch && <Item title="Branch">{source.branch}</Item>}
        {source?.root_dir && <Item title="Folder">{source.root_dir}</Item>}
        <Item title="Newest deploy">
          <Load query={deploys}>
            {({ items: [newest] }) =>
              newest ? <Newest deploy={newest} /> : <span>Not deployed yet</span>
            }
          </Load>
        </Item>
      </dl>
    </Panel>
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

function Newest({ deploy }: { deploy: Deploy }) {
  const [word, color] = deploy.live ? (['Live', 'text-live'] as const) : STATES[deploy.state]
  const page = deployPage(deploy.id)
  const number = `Number ${deploy.number}`
  return (
    <div className="flex flex-col gap-1">
      <p className="flex flex-wrap gap-x-3">
        <span className={color}>{word}</span>
        {page ? (
          <Link to={page} className="underline">
            {number}
          </Link>
        ) : (
          <span>{number}</span>
        )}
        {deploy.commit_sha && <code>{deploy.commit_sha.slice(0, 7)}</code>}
        <time dateTime={new Date(deploy.created_at).toISOString()} className="text-muted">
          {new Date(deploy.created_at).toLocaleString()}
        </time>
      </p>
      {deploy.commit_message && <p className="break-words">{deploy.commit_message}</p>}
      {deploy.reason && <p className="break-words text-muted">{deploy.reason}</p>}
    </div>
  )
}

const STATES = {
  queued: ['Waiting', 'text-building'],
  building: ['Building', 'text-building'],
  starting: ['Starting', 'text-building'],
  checking: ['Checking', 'text-building'],
  ready: ['Ready', 'text-asleep'],
  failed: ['Failed', 'text-failed'],
  canceled: ['Canceled', 'text-muted'],
} as const
