import { Link, useParams, useSearch } from '@tanstack/react-router'
import { GitBranch, Globe, Plus, Settings } from 'lucide-react'
import { lazy, useMemo } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, ProjectMap as Data } from '../../api/schema'
import { buttonLook, Empty, Load, Screen } from '../../ui'
import { Status } from '../../ui/Status'
import { Tabs } from '../../ui/Tabs'
import { Tile } from '../../ui/Tile'
import { type Item, places } from '../map/facts'
import { DeployAll } from './DeployAll'
import { hasMany } from './deploy-all'
import { More, moreLook } from './More'
import { PowerAll } from './PowerAll'
import { projectTabs, Trail } from './tabs'

const ProjectMap = lazy(() => import('../map/ProjectMap'))

export default function ProjectPage() {
  const { projectId = '' } = useParams({ strict: false })
  const at = { params: { path: { id: projectId } } }
  const project = api.useQuery('get', '/projects/{id}', at)
  // Deploys also start by themselves, for example after a push.
  const map = api.useQuery('get', '/projects/{id}/map', at, { refetchInterval: 10_000 })
  return (
    <Load query={project}>
      {(found) => <Load query={map}>{(data) => <Page project={found} data={data} />}</Load>}
    </Load>
  )
}

/** A tab for each environment with its map, and then the other parts of the project. */
function Page({ project, data }: { project: Project; data: Data }) {
  const { tab: path } = useParams({ strict: false })
  const { environment } = useSearch({ strict: false }) as { environment?: string }
  const can = useCan()
  const all = useMemo(() => places(project.id, data), [project.id, data])
  const base = `/projects/${project.id}`
  const place = all.find(({ id }) => id === environment) ?? all[0]
  // What is made from here goes to the environment on the screen.
  const here = place ? { environment: place.id } : {}
  const tab = projectTabs.find((one) => one.path === path)
  const mayAdd = all.some(({ id }) =>
    can('services.create', { ...project, project_id: project.id, environment_id: id }),
  )
  const mayAddDatabase =
    place !== undefined &&
    can('databases.create', { ...project, project_id: project.id, environment_id: place.id })
  // It belongs to the environment on the screen, so the other tabs do not have it.
  const mayDeployAll =
    path === undefined &&
    place !== undefined &&
    hasMany(place.items) &&
    can('deploys.create', { ...project, project_id: project.id, environment_id: place.id })
  const mayStopAll =
    path === undefined &&
    place !== undefined &&
    hasMany(place.items) &&
    can('services.update', { ...project, project_id: project.id, environment_id: place.id })
  const mayAddEnvironment = can('environments.create', { ...project, project_id: project.id })
  return (
    <div>
      <Trail steps={[{ to: '/projects', title: 'Projects' }]} />
      <Screen
        title={project.name}
        icon={<Tile size="large" name={project.name} />}
        status={<ProjectStatus all={all.flatMap(({ items }) => items)} />}
        about={countOf(data)}
        actions={
          <>
            {mayDeployAll && (
              <div className="max-md:hidden">
                <DeployAll key={place.id} place={place} />
              </div>
            )}
            {(mayAdd || mayAddDatabase || mayStopAll) && (
              <More>
                {mayAdd && (
                  <Link to="/templates" className={moreLook}>
                    One-click service
                  </Link>
                )}
                {mayAddDatabase && (
                  <Link to="/databases/new" search={here} className={moreLook}>
                    New database
                  </Link>
                )}
                {mayAdd && (
                  <Link to={`/compose/new/${project.id}`} search={here} className={moreLook}>
                    New Compose project
                  </Link>
                )}
                {mayStopAll && <PowerAll key={place.id} place={place} />}
              </More>
            )}
            {mayAdd && (
              <Link to={`${base}/new-app`} search={here} className={buttonLook()}>
                <Plus size={16} />
                New app
              </Link>
            )}
          </>
        }
      >
        {/* The bar on top has no room for it on a phone. */}
        {mayDeployAll && (
          <div className="md:hidden">
            <DeployAll key={place.id} place={place} />
          </div>
        )}
        <Tabs
          label="Parts"
          tabs={[
            ...all.map(({ id, name }, i) => ({
              to: base,
              search: i === 0 ? {} : { environment: id },
              active: path === undefined && id === place?.id,
              title: name,
              icon: i === 0 ? Globe : GitBranch,
            })),
            ...projectTabs
              .filter((one) => one.fits?.(data.environments) ?? true)
              .map((one) => ({
                to: `${base}/${one.path}`,
                title: one.title,
                ...(one.path === 'settings' && { icon: Settings }),
              })),
          ]}
        >
          {mayAddEnvironment && (
            <Link
              to={`${base}/settings`}
              search={{ new: 'environment' }}
              className="flex h-9 shrink-0 items-center gap-2 rounded-md px-3 font-medium whitespace-nowrap text-muted transition-colors hover:bg-raised hover:text-text"
            >
              <Plus size={16} />
              New environment
            </Link>
          )}
        </Tabs>
        {path === undefined && place ? (
          <ProjectMap key={place.id} project={project} place={place} />
        ) : tab ? (
          <tab.Component project={project} />
        ) : (
          <Empty>There is nothing at this address.</Empty>
        )}
      </Screen>
    </div>
  )
}

/** The one that needs a look comes first. */
function ProjectStatus({ all }: { all: Item[] }) {
  const looks = all.flatMap(({ status }) => status?.look ?? [])
  const failed = looks.filter((look) => look === 'failed').length
  if (failed > 0) return <Status look="failed">{`${failed} failed`}</Status>
  if (looks.includes('building')) return <Status look="building">Building</Status>
  if (looks.includes('live')) return <Status look="live">Live</Status>
  return null
}

/** Such as `3 apps and services, 2 databases`. */
function countOf({ services }: Data) {
  const databases = services.filter(({ kind }) => kind === 'database').length
  const others = services.length - databases
  const count = (many: number, one: string) => `${many} ${one}${many === 1 ? '' : 's'}`
  return `${count(others, 'app')}, ${count(databases, 'database')}`
}
