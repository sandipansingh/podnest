import { Link, useParams } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Environment, Project, Service } from '../../api/schema'
import { Empty, Load, Screen } from '../../ui'
import { useEnvironments, useServices } from './data'
import { sourceName } from './source'
import { projectTabs, TabLinks, Trail } from './tabs'

export default function ProjectPage() {
  const { projectId = '' } = useParams({ strict: false })
  const project = api.useQuery('get', '/projects/{id}', { params: { path: { id: projectId } } })
  return <Load query={project}>{(found) => <Page project={found} />}</Load>
}

function Page({ project }: { project: Project }) {
  const { tab: path } = useParams({ strict: false })
  const can = useCan()
  const environments = useEnvironments(project.id)
  const base = `/projects/${project.id}`
  const mayAdd = environments.data?.some(({ id }) =>
    can('services.create', { ...project, project_id: project.id, environment_id: id }),
  )
  const tab = projectTabs.find((one) => one.path === path)
  return (
    <div>
      <Trail steps={[{ to: '/projects', title: 'Projects' }]} />
      <Screen
        title={project.name}
        actions={
          mayAdd && (
            <div className="flex flex-wrap justify-end gap-2">
              <Link
                to="/templates"
                className="rounded-sm border border-line-strong px-3 py-1.5 font-medium"
              >
                One-click service
              </Link>
              <Link
                to={`/compose/new/${project.id}`}
                className="rounded-sm border border-line-strong px-3 py-1.5 font-medium"
              >
                New Compose project
              </Link>
              <Link
                to={`${base}/new-app`}
                className="rounded-sm bg-button px-3 py-1.5 font-medium text-button-text"
              >
                New app
              </Link>
            </div>
          )
        }
      >
        <TabLinks base={base} first="Apps" tabs={projectTabs} />
        {path === undefined ? (
          <Load query={environments}>
            {(all) => <Services project={project} environments={all} />}
          </Load>
        ) : tab ? (
          <tab.Component project={project} />
        ) : (
          <Empty>There is nothing at this address.</Empty>
        )}
      </Screen>
    </div>
  )
}

function Services(props: { project: Project; environments: Environment[] }) {
  const services = useServices(props.project.id)
  return (
    <Load query={services}>
      {(all) =>
        props.environments.map((environment) => (
          <section
            key={environment.id}
            aria-labelledby={environment.id}
            className="flex flex-col gap-3"
          >
            <h2 id={environment.id} className="font-medium">
              {environment.name}
            </h2>
            <List items={all.filter((one) => one.environment_id === environment.id)} />
          </section>
        ))
      }
    </Load>
  )
}

function List({ items }: { items: Service[] }) {
  if (items.length === 0) return <Empty>Nothing runs here yet.</Empty>
  return (
    <ul className="divide-y divide-line rounded-md border border-line bg-panel">
      {items.map((service) => (
        <li key={service.id} className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3">
          <Name service={service} />
          <span className="min-w-0 truncate text-muted">
            {service.kind === 'app' ? sourceName(service.source) : KINDS[service.kind]}
          </span>
          {service.kind === 'app' && (
            <span className={`ml-auto ${service.live_deploy_id ? 'text-live' : 'text-muted'}`}>
              {service.live_deploy_id ? 'Live' : 'Not live'}
            </span>
          )}
        </li>
      ))}
    </ul>
  )
}

const KINDS = {
  app: 'App',
  database: 'Database',
  compose: 'Docker Compose',
  template: 'One-click service',
}

function Name({ service }: { service: Service }) {
  const to = {
    app: `/projects/${service.project_id}/apps/${service.id}`,
    database: `/databases/${service.id}`,
    compose: `/compose/${service.id}`,
    template: `/templates/installed/${service.id}`,
  }[service.kind]
  if (!to) return <span className="break-words">{service.name}</span>
  return (
    <Link to={to} className="font-medium break-words hover:underline">
      {service.name}
    </Link>
  )
}
