import { Link, useParams, useSearch } from '@tanstack/react-router'
import { GitBranch, Globe, Plus, Settings } from 'lucide-react'
import { lazy, useMemo } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, ProjectMap as Data } from '../../api/schema'
import { buttonLook, Empty, Load, Screen } from '../../ui'
import { Tabs } from '../../ui/Tabs'
import { places } from '../map/facts'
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
  const tab = projectTabs.find((one) => one.path === path)
  const mayAdd = all.some(({ id }) =>
    can('services.create', { ...project, project_id: project.id, environment_id: id }),
  )
  const mayAddEnvironment = can('environments.create', { ...project, project_id: project.id })
  return (
    <div>
      <Trail steps={[{ to: '/projects', title: 'Projects' }]} />
      <Screen
        title={project.name}
        about={countOf(data)}
        actions={
          mayAdd && (
            <Link to={`${base}/new-app`} className={buttonLook()}>
              New app
            </Link>
          )
        }
      >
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
            ...projectTabs.map((one) => ({
              to: `${base}/${one.path}`,
              title: one.title,
              ...(one.path === 'settings' && { icon: Settings }),
            })),
          ]}
        >
          {mayAddEnvironment && (
            <Link
              to={`${base}/settings`}
              className="flex shrink-0 items-center gap-2 px-3 py-2 whitespace-nowrap text-muted hover:text-text"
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

/** Such as `3 apps and services, 2 databases`. */
function countOf({ services }: Data) {
  const databases = services.filter(({ kind }) => kind === 'database').length
  const others = services.length - databases
  const count = (many: number, one: string) => `${many} ${one}${many === 1 ? '' : 's'}`
  return `${count(others, 'app')}, ${count(databases, 'database')}`
}
