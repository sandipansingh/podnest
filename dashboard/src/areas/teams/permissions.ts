import { allows, type Place, type Role } from '../../api/access'

type Thing = { name: string; title: string; verbs: string[] }

const all = ['read', 'create', 'update', 'delete']

/**
 * What the boxes offer. A permission that is missing here is not lost: roles that have it keep it,
 * and it can be typed into the field below the boxes.
 */
export const things: Thing[] = [
  { name: 'projects', title: 'Projects', verbs: [...all, 'export'] },
  { name: 'environments', title: 'Environments', verbs: all },
  { name: 'services', title: 'Apps and services', verbs: [...all, 'restart', 'terminal'] },
  { name: 'env_vars', title: 'Env vars', verbs: all },
  { name: 'deploys', title: 'Deploys', verbs: ['read', 'create', 'rollback'] },
  { name: 'logs', title: 'Logs', verbs: ['read'] },
  { name: 'usage', title: 'Usage', verbs: ['read'] },
  { name: 'domains', title: 'Domains', verbs: all },
  { name: 'volumes', title: 'Volumes', verbs: all },
  { name: 'databases', title: 'Databases', verbs: all },
  { name: 'backups', title: 'Backups', verbs: [...all, 'restore', 'verify'] },
  {
    name: 'servers',
    title: 'Servers',
    verbs: [...all, 'protect', 'mount', 'host_network', 'database_addresses', 'run'],
  },
  { name: 'ci_runners', title: 'GitHub runners', verbs: ['update'] },
  { name: 'sandboxes', title: 'Sandboxes', verbs: ['read', 'create', 'run', 'stop'] },
  { name: 'connections', title: 'Connections', verbs: all },
  { name: 'notifications', title: 'Notifications', verbs: all },
  { name: 'alerts', title: 'Alerts', verbs: ['read'] },
  { name: 'assistant', title: 'Assistant', verbs: ['read', 'update', 'use'] },
  { name: 'tags', title: 'Tags', verbs: ['read'] },
  { name: 'members', title: 'Members', verbs: all },
  { name: 'invites', title: 'Invites', verbs: ['read', 'create', 'delete'] },
  { name: 'roles', title: 'Roles', verbs: all },
  { name: 'limits', title: 'Limits', verbs: all },
  { name: 'plans', title: 'Approvals', verbs: ['read', 'approve'] },
  { name: 'audit', title: 'History', verbs: ['read'] },
  { name: 'bin', title: 'Bin', verbs: ['purge'] },
  { name: 'api_keys', title: 'API keys', verbs: ['read', 'delete'] },
  { name: 'sso', title: 'Company login', verbs: all },
  { name: 'teams', title: 'Teams', verbs: all },
  { name: 'settings', title: 'Settings', verbs: ['read', 'update'] },
  { name: 'system', title: 'Podnest itself', verbs: ['read', 'update'] },
]

const VERBS: Record<string, string> = {
  '*': 'everything',
  update: 'change',
  rollback: 'go back',
  terminal: 'open a terminal',
  verify: 'check',
  protect: 'change protection',
  run: 'run commands',
  purge: 'delete forever',
  // Whoever has one of these controls the whole server.
  'servers.*': 'everything but its network in apps and the addresses for databases (full control)',
  'servers.mount': 'use its folders (full control)',
  'servers.host_network': 'use its network in apps (reaches all apps)',
  'servers.database_addresses': 'choose which addresses reach databases (changes the firewall)',
  'servers.run': 'run commands as root',
}

export const verbInWords = (verb: string, thing = '') =>
  VERBS[`${thing}.${verb}`] ?? VERBS[verb] ?? verb

/** `deploys.rollback` as `Deploys: go back`. */
export function inWords(permission: string): string {
  if (permission === '*') return 'Everything'
  const [name, verb = ''] = permission.split('.')
  if (name === '*') return `${verbInWords(verb).replace(/^./, (c) => c.toUpperCase())} everything`
  const thing = things.find((one) => one.name === name)
  return thing ? `${thing.title}: ${verbInWords(verb, name)}` : permission
}

/** Whether a list such as `['projects.*']` gives a permission. */
export const holds = (permissions: string[], wanted: string) =>
  allows([{ id: '', name: '', role: '', permissions }], wanted)

/** Nobody can hand out more than they have in the same place. The server checks it too. */
export const mayGive = (mine: Role[], permissions: string[], place: Place) =>
  permissions.every((permission) => allows(mine, permission, place))

/** Adds or removes one. A wider one takes the place of those it covers. */
export function toggle(permissions: string[], changed: string): string[] {
  if (permissions.includes(changed)) return permissions.filter((one) => one !== changed)
  return [...permissions.filter((one) => !holds([changed], one)), changed].toSorted()
}
