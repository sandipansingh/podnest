import type { EditService, NewDatabaseVersion, NewService, PublicAccess } from '../../api/schema'

/** What a person can change about a running database. */
export type Limits = {
  memory_mb: number | undefined
  cpu_milli: number | undefined
  image: string | undefined
  /** Settings of the database's own program. */
  options: Record<string, string> | undefined
}

const text = (form: FormData, name: string) => String(form.get(name) ?? '').trim() || undefined

const number = (form: FormData, name: string) => {
  const filled = text(form, name)
  return filled === undefined ? undefined : Number(filled)
}

/** One on each line, as `name = value`. A name without a value is an error that the server explains. */
const optionsFrom = (lines: string) => {
  const options = lines
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line && !line.startsWith('#'))
    .map((line) => {
      const [name = '', ...value] = line.split('=')
      return [name.trim(), value.join('=').trim()] as const
    })
  return options.length > 0 ? Object.fromEntries(options) : undefined
}

export const optionsText = (options: Limits['options']) =>
  Object.entries(options ?? {})
    .map(([name, value]) => `${name} = ${value}`)
    .join('\n')

const limitsFrom = (form: FormData): Limits => {
  const cores = number(form, 'cores')
  return {
    memory_mb: number(form, 'memory_mb'),
    cpu_milli: cores === undefined ? undefined : Math.round(cores * 1000),
    image: text(form, 'image'),
    options: optionsFrom(String(form.get('options') ?? '')),
  }
}

/** Without what is empty, so that the server fills in its own defaults. */
const filled = <T extends object>(all: T) =>
  Object.fromEntries(Object.entries(all).filter(([, value]) => value !== undefined)) as Partial<T>

/** The settings of a service are of any shape, so nothing about them is taken for granted. */
export function limitsOf(settings: unknown): Limits {
  const all = (settings ?? {}) as Record<string, unknown>
  const options = Object.entries(all.options ?? {}).filter(([, value]) => typeof value === 'string')
  return {
    memory_mb: typeof all.memory_mb === 'number' ? all.memory_mb : undefined,
    cpu_milli: typeof all.cpu_milli === 'number' ? all.cpu_milli : undefined,
    image: typeof all.image === 'string' ? all.image : undefined,
    options: options.length > 0 ? Object.fromEntries(options) : undefined,
  }
}

export const isStopped = (settings: unknown) =>
  (settings as { stopped?: unknown } | null | undefined)?.stopped === true

/** What makes a MongoDB a replica set of one server. The server takes no other name. */
const replicaSet = { 'replication.replSetName': 'podnest' }

const isReplicaSet = (settings: unknown) =>
  // MongoDB's settings are the same in capitals.
  Object.keys(limitsOf(settings).options ?? {}).some(
    (name) => name.toLowerCase() === 'replication.replsetname',
  )

/** If a save makes a MongoDB a replica set or ends that, so its address changes. */
export const changesAddress = (before: unknown, edit: EditService) => {
  const wanted = edit.settings as { options?: unknown } | null | undefined
  return (
    wanted?.options !== undefined &&
    isReplicaSet(before) !== isReplicaSet({ options: wanted.options })
  )
}

export function newFrom(form: FormData): NewService {
  const wanted = limitsFrom(form)
  if (form.has('replica_set')) wanted.options = { ...wanted.options, ...replicaSet }
  const limits = filled(wanted)
  const server = text(form, 'server_id')
  return {
    environment_id: text(form, 'environment_id') ?? '',
    kind: 'database',
    name: text(form, 'name') ?? '',
    ...(server && { server_id: server }),
    database: {
      engine: text(form, 'engine') ?? '',
      ...filled({
        version: text(form, 'version'),
        username: text(form, 'username'),
        database_name: text(form, 'database_name'),
        // Spaces count in a password.
        password: String(form.get('password') ?? '') || undefined,
      }),
    },
    // The API describes only the settings of apps.
    ...(Object.keys(limits).length > 0 && { settings: limits as NewService['settings'] }),
  }
}

/** The same for the same settings in another order. */
const compared = (limit: Limits[keyof Limits]) =>
  typeof limit === 'object' ? JSON.stringify(Object.entries(limit).sort()) : limit

/** Only what is different from `now`, or nothing if all is the same. */
export function editFrom(
  form: FormData,
  now: { name: string; settings: unknown },
): EditService | undefined {
  const name = text(form, 'name') ?? ''
  const [before, after] = [limitsOf(now.settings), limitsFrom(form)]
  // A kind without limits has no fields for them.
  const names = (['memory_mb', 'cpu_milli', 'image', 'options'] as const).filter(
    (limit) =>
      form.has(limit === 'cpu_milli' ? 'cores' : limit) &&
      compared(before[limit]) !== compared(after[limit]),
  )
  // `null` puts a limit back to its default.
  const settings = Object.fromEntries(
    names.map((limit) => [limit, after[limit] ?? null]),
  ) as unknown as EditService['settings'] // The API describes it only as an object.
  if (name === now.name && names.length === 0) return undefined
  return { ...(name !== now.name && { name }), ...(names.length > 0 && { settings }) }
}

/** IP addresses and ranges, one on each line. None means everybody. */
export const addressesFrom = (form: FormData) =>
  String(form.get('allowed_addresses') ?? '')
    .split(/[\s,]+/)
    .filter(Boolean)

export function openFrom(form: FormData): PublicAccess {
  const port = number(form, 'port')
  return {
    enabled: true,
    ...(port !== undefined && { port }),
    tls: form.get('tls') !== null,
    allowed_addresses: addressesFrom(form),
  }
}

export function versionFrom(form: FormData, store_id: string): NewDatabaseVersion {
  return {
    version: text(form, 'version') ?? '',
    store_id,
    ...filled({ image: text(form, 'image') }),
  }
}
