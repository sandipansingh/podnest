import type { Connection, Project, Service } from '../../api/schema'

export type Known = {
  servers: number
  connections: Pick<Connection, 'kind'>[]
  projects: Pick<Project, 'id'>[]
  apps: Pick<Service, 'id' | 'project_id'>[]
  domains: number
  plans: number
}

/** What a new install still needs. The steps can be done in any order. */
export function stepsOf({ servers, connections, projects, apps, domains, plans }: Known) {
  const [project] = projects
  const [app] = apps
  return [
    {
      title: 'Add a server',
      about: 'Your apps run on it.',
      done: servers > 0,
      to: '/servers/new',
    },
    {
      title: 'Connect GitHub',
      about: 'For private repositories, and to deploy each push.',
      done: connections.some(({ kind }) => kind === 'git'),
      to: '/connect',
    },
    {
      title: 'Create an app',
      about: 'From a Git repository or a Docker image.',
      done: apps.length > 0,
      to: project ? `/projects/${project.id}/new-app` : '/projects/new',
    },
    {
      title: 'Add your own domain',
      about: 'An app has an address without one too.',
      done: domains > 0,
      to: app ? `/projects/${app.project_id}/apps/${app.id}/domains` : '/domains',
    },
    {
      title: 'Set up a backup plan',
      about: 'Copies of your databases, kept in another place.',
      done: plans > 0,
      to: '/backups',
    },
  ]
}
