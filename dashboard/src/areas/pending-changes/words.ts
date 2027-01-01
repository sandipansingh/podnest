import type { PendingChange, PendingChanges, Service } from '../../api/schema'

/** The same names as in the forms where these are set. */
const SETTINGS: Record<string, string> = {
  build: 'How to build',
  dockerfile: 'Dockerfile',
  build_on: 'Where to build',
  base_images: 'Private base images',
  submodules: 'Private submodules',
  install_command: 'Install command',
  build_command: 'Build command',
  output_dir: 'Output folder',
  patch: 'Patch',
  start_command: 'Start command',
  start_arguments: 'Arguments for the image’s own program',
  before_live_command: 'Command before going live',
  before_live_minutes: 'Minutes for the command before going live',
  after_live_command: 'Command after going live',
  port: 'Port',
  health_path: 'Health check path',
  health_timeout_seconds: 'Seconds to wait for the health check',
  memory_mb: 'Memory in MB',
  cpu_milli: 'Processor cores',
  copies: 'Copies',
  most_copies: 'Most copies when busy',
  keep_git: 'Keep the Git folder for the build',
  save_database: 'Save the database before each new version',
  only_jobs: 'Only scheduled jobs',
  gpus: 'Graphics cards',
  host_network: "The server's own network",
  'docker.user': 'User',
  'docker.working_dir': 'Working folder',
  'docker.stop_signal': 'Stop signal',
  'docker.stop_seconds': 'Seconds to stop',
  'docker.shm_mb': 'Shared memory in MB',
  'docker.tmpfs': 'Folders in memory',
  'docker.ulimits': 'Limits',
  'docker.sysctls': 'Network settings',
  'docker.hosts': 'More host names',
  'docker.init': 'Clean up after processes that the app leaves behind',
  'docker.read_only': 'The app cannot change its files',
  'docker.drop_rights': 'Take all special rights of Linux away',
  'docker.keep_rights': 'Rights to keep',
  // Those of a Compose project.
  path: 'Path of the Compose file',
  web: 'Pages for visitors',
  open_ports: 'Open its ports on the server',
  timeout_seconds: 'Seconds until everything must work',
  swarm: 'Docker Swarm',
}

const SOURCE: Record<string, string> = {
  kind: 'Kind of source',
  repo: 'Code',
  branch: 'Branch',
  tag_pattern: 'Tags that deploy',
  root_dir: 'Folder in the repository',
}

const FILES: Record<string, string> = { compose_file: 'Compose file', other_files: 'Other files' }

type Named = Pick<PendingChange, 'kind' | 'name'>

/** What changed, as its form calls it. One that is newer than this list keeps its own name. */
export function nameOf({ kind, name }: Named): string {
  const names = { setting: SETTINGS, source: SOURCE, file: FILES, env_var: {}, volume: {} }[kind]
  return (names as Record<string, string>)[name] ?? name
}

/** Said after a name that somebody chose. */
export const kindOf = ({ kind }: Named): string | undefined =>
  kind === 'env_var' ? 'Env var' : kind === 'volume' ? 'Volume' : undefined

export const NOTHING = 'Nothing'

/** A value as people read it. */
export function valueOf(change: Named, value: unknown): string {
  if (value === null || value === undefined) return NOTHING
  if (typeof value === 'boolean') return value ? 'On' : 'Off'
  if (change.kind === 'setting' && change.name === 'cpu_milli') return String(Number(value) / 1000)
  if (value === '') return 'Empty'
  if (Array.isArray(value)) {
    return value.map((one) => valueOf({ ...change, name: '' }, one)).join(', ') || NOTHING
  }
  if (typeof value !== 'object') return String(value)
  if ('image' in value) return String(value.image)
  if ('kind' in value && Object.keys(value).length === 1) return String(value.kind)
  const parts = Object.entries(value).filter(([, one]) => one !== null)
  return parts.map(([name, one]) => `${name}: ${valueOf({ ...change, name: '' }, one)}`).join(', ')
}

/** Why there is no value to see, or why both are the same. */
export function noteOf(change: PendingChange): string | undefined {
  const { kind, before, after } = change
  if (kind === 'file' || (kind === 'setting' && change.secret))
    return 'Its text can hold passwords, so it is not shown.'
  if (kind === 'env_var') {
    if (change.secret) return 'It is secret, so its value is not shown.'
    if (before === null && after === null) return 'Its value is not kept here, so it is not shown.'
    if (before === after) return 'It has the same value. Whether the build gets it changed.'
  }
  if (kind === 'volume' && change.change === 'changed' && before === after) {
    return 'The text of this file changed.'
  }
  if (before === null && after === null) return 'It is too long to show here.'
  return undefined
}

export const CHANGES = { added: 'New', changed: 'Changed', removed: 'Removed' }

/** Of all, also of those that this person may not see. */
export const countOf = ({ changes, hidden }: PendingChanges) => changes.length + hidden

/**
 * The line on the page of an app, or nothing if all is live. New versions wait too while automatic
 * deploys are paused, so another one would not help.
 */
export function lineOf(
  all: PendingChanges,
  { auto_deploy_paused_at }: Pick<Service, 'auto_deploy_paused_at'>,
): { text: string; about?: string; deploy: boolean } | undefined {
  const count = countOf(all)
  if (count === 0) return undefined
  const [changes, wait, are] =
    count === 1 ? ['1 change', 'waits', 'is'] : [`${count} changes`, 'wait', 'are']
  if (auto_deploy_paused_at) {
    return {
      text: `${changes} ${are} not live`,
      about: 'New versions wait until automatic deploys go on.',
      deploy: false,
    }
  }
  if (all.on_its_way) return { text: `${changes} ${are} on the way`, deploy: false }
  return { text: `${changes} ${wait} for the next deploy`, deploy: true }
}

/** What the list cannot say. */
export function gapsOf({ hidden, not_compared, complete }: PendingChanges): string[] {
  const gaps: string[] = []
  if (hidden > 0) {
    gaps.push(`${hidden} more ${hidden === 1 ? 'is' : 'are'} not shown, because of your role.`)
  }
  if (not_compared.length > 0) {
    const names = not_compared.join(', ')
    gaps.push(
      `Podnest cannot tell whether ${names} changed, because the value is in a secret store. A deploy reads it again.`,
    )
  }
  if (!complete) {
    gaps.push(
      'The live version is from before Podnest kept its settings, so some changes may be missing here. The next deploy ends that.',
    )
  }
  return gaps
}

/** Who did it, for people. */
export function whoOf(by: NonNullable<PendingChange['by']>): string {
  if (by.actor_type === 'system') return 'Podnest'
  const name = by.actor_name ?? 'Somebody who is gone'
  if (by.actor_type === 'api_key') return `API key ${name}`
  return by.actor_type === 'mcp' ? `AI tool of ${name}` : name
}
