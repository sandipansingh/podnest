import type {
  EditServer,
  NewServer,
  OtherKey,
  Server,
  Service,
  ServiceUsageNow,
} from '../../api/schema'
import type { Look } from '../../ui/Status'

/** The word for the state of a server, and its color. */
export function stateOf(status: string, checking = false): { word: string; look: Look } {
  if (checking) return { word: 'Checking', look: 'building' }
  // Podnest's own server is `ok` until it was looked at for the first time.
  if (status === 'online' || status === 'ok') return { word: 'Online', look: 'live' }
  if (status === 'offline') return { word: 'Offline', look: 'failed' }
  if (status === 'waiting') return { word: 'Not checked', look: 'asleep' }
  return { word: status, look: 'asleep' }
}

/** Such as `root@203.0.113.7`. Empty if the person may not see it, or if it has none. */
export function addressOf({ host, port, username }: Server): string | undefined {
  if (!host) return undefined
  const name = host.includes(':') && port !== 22 ? `[${host}]` : host
  return `${username ?? 'root'}@${name}${port && port !== 22 ? `:${port}` : ''}`
}

/** What the person wrote, by the name of the field. */
export type Form = Record<string, string | undefined>

/** `team_id` is empty for a server that every team may use. */
export function newServerOf(form: Form, team_id: string | null): NewServer {
  return {
    team_id,
    name: form.name ?? '',
    host: form.host ?? '',
    port: form.port ? Number(form.port) : null,
    username: form.username || null,
    via_id: form.via_id || null,
    private_key: form.private_key ? `${form.private_key}\n` : null,
  }
}

/** Podnest makes a key if the person has none. */
export const otherKeyOf = (form: Form): OtherKey => ({
  private_key: form.own && form.private_key ? `${form.private_key}\n` : null,
  remove_old: Boolean(form.remove_old),
})

/** Through which servers Podnest can reach this one: only one in between, of the same team. */
export const waysTo = (servers: Server[], team_id: string | null, id?: string): Server[] =>
  id && servers.some((server) => server.via_id === id)
    ? []
    : servers.filter(
        (server) =>
          server.kind !== 'local' &&
          server.id !== id &&
          !server.via_id &&
          (server.team_id ?? null) === team_id,
      )

/** The request for what changed, or nothing. */
export function editOf(server: Server, form: Form): EditServer | undefined {
  const edit: EditServer = {}
  if (form.name && form.name !== server.name) edit.name = form.name
  if (form.host && form.host !== server.host) edit.host = form.host
  if (form.username && form.username !== server.username) edit.username = form.username
  if (form.port && Number(form.port) !== server.port) edit.port = Number(form.port)
  // Empty means directly, so it is sent too.
  if (form.via_id !== undefined && form.via_id !== (server.via_id ?? '')) edit.via_id = form.via_id
  const builds = Number(form.builds_at_once)
  if (builds && builds !== server.builds_at_once) edit.builds_at_once = builds
  for (const name of ['build_memory_mb', 'build_minutes'] as const) {
    if (form[name] === undefined) continue
    const limit = form[name] ? Number(form[name]) : null
    if (limit !== (server[name] ?? null)) edit[name] = limit
  }
  // A box without a tick is not in the form. So a form that has the boxes says so.
  if (form.has_roles) {
    const roles = ['run', 'build'].filter((role) => form[`role_${role}`])
    if (roles.join() !== rolesOf(server).join()) edit.roles = roles
  }
  return Object.keys(edit).length > 0 ? edit : undefined
}

const rolesOf = (server: Server) => ['run', 'build'].filter((role) => server.roles.includes(role))

/** What a server is for, in words. */
export function workOf(server: Server): string {
  const words = rolesOf(server).map((role) => (role === 'run' ? 'Runs apps' : 'Builds apps'))
  return words.length === 2 ? 'Runs and builds apps' : (words[0] ?? '')
}

/** Whether apps of this team that run on the server `runs_on` can be built on this one. */
export const canBuildFor = (server: Server, team_id: string, runs_on: string): boolean =>
  server.kind !== 'local' &&
  server.id !== runs_on &&
  server.roles.includes('build') &&
  (!server.team_id || server.team_id === team_id)

/** The command that lets Podnest sign in. Run it on the server, as the user Podnest signs in as. */
export function commandFor(publicKey: string): string {
  const key = publicKey.trim().replaceAll("'", '')
  return `umask 077; mkdir -p ~/.ssh && echo '${key}' >> ~/.ssh/authorized_keys`
}

/** Whether a server has this text in its name or address. */
export function finds(server: Server, text: string): boolean {
  const wanted = text.trim().toLowerCase()
  return [server.name, addressOf(server)].some((one) => one?.toLowerCase().includes(wanted))
}

/**
 * What runs on a server: the services that belong to it, and copies of apps of other servers. Those
 * that use the most come first, and those that are not measured last.
 */
export function runsOn(server_id: string, services: Service[], heaviest: ServiceUsageNow[] = []) {
  const here = services.flatMap((service) => {
    const copy = service.server_id !== server_id
    if (copy && !service.copies_on?.includes(server_id)) return []
    return [{ service, copy, usage: heaviest.find((one) => one.service_id === service.id) }]
  })
  const place = ({ service }: (typeof here)[number]) => {
    const at = heaviest.findIndex((one) => one.service_id === service.id)
    return at < 0 ? heaviest.length : at
  }
  return here.sort((one, other) => place(one) - place(other))
}
