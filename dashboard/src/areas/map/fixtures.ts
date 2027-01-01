import type { MapDomain, MapService, ProjectMap } from '../../api/schema'

// Only for tests.

export const service = (id: string, more: Partial<MapService> = {}): MapService => ({
  id,
  name: id,
  environment_id: 'production',
  kind: 'app',
  live: false,
  stopped: false,
  crashing: false,
  server_lost: false,
  servers: [{ id: 'srv_local', name: 'Main' }],
  ...more,
})

export const domain = (host: string, service_id: string, path = '/'): MapDomain => ({
  id: `${host}${path}`,
  host,
  path,
  service_id,
  status: 'ready',
})

export const map = (more: Partial<ProjectMap>): ProjectMap => ({
  environments: [
    { id: 'production', project_id: 'prj', name: 'Production', kind: 'production' },
    { id: 'staging', project_id: 'prj', name: 'Staging', kind: 'standard' },
  ],
  services: [],
  domains: [],
  links: [],
  ...more,
})
