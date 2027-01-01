import type { Connection, Project, Server, Service } from '../../api/schema'

export type Known = {
  servers: Pick<Server, 'id'>[]
  connections: Pick<Connection, 'kind'>[]
  projects: Pick<Project, 'id'>[]
  apps: Pick<Service, 'id' | 'project_id'>[]
  domains: number
  plans: number
}

/** The server that Podnest itself runs on. It is always there. */
const LOCAL = 'srv_local'

/** What a new install still needs. The steps can be done in any order. */
export function stepsOf({ servers, connections, projects, apps, domains, plans }: Known) {
  const [project] = projects
  const [app] = apps
  return [
    {
      title: 'Connect GitHub',
      about: 'For private repositories, and to deploy each push.',
      done: connections.some(({ kind }) => kind === 'git'),
      to: '/connect',
    },
    {
      title: 'Create an app',
      about: project
        ? 'From a Git repository or a Docker image.'
        : 'It goes into a project, so you create that first.',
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
    {
      title: 'Add another server',
      about: 'Only if you want to. Your apps can run on this one.',
      done: servers.some(({ id }) => id !== LOCAL),
      to: '/servers/new',
      optional: true,
    },
  ]
}

export const isFinished = (steps: ReturnType<typeof stepsOf>) =>
  steps.every(({ done, optional }) => done || optional)
