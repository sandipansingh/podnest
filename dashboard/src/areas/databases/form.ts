import type { EditService, NewService, PublicAccess } from '../../api/schema'

/** What a person can change about a running database. */
export type Limits = {
  memory_mb: number | undefined
  cpu_milli: number | undefined
  image: string | undefined
}

const text = (form: FormData, name: string) => String(form.get(name) ?? '').trim() || undefined

const number = (form: FormData, name: string) => {
  const filled = text(form, name)
  return filled === undefined ? undefined : Number(filled)
}

const limitsFrom = (form: FormData): Limits => {
  const cores = number(form, 'cores')
  return {
    memory_mb: number(form, 'memory_mb'),
    cpu_milli: cores === undefined ? undefined : Math.round(cores * 1000),
    image: text(form, 'image'),
  }
}

/** Without what is empty, so that the server fills in its own defaults. */
const filled = <T extends object>(all: T) =>
  Object.fromEntries(Object.entries(all).filter(([, value]) => value !== undefined)) as Partial<T>

/** The settings of a service are of any shape, so nothing about them is taken for granted. */
export function limitsOf(settings: unknown): Limits {
  const all = (settings ?? {}) as Record<string, unknown>
  return {
    memory_mb: typeof all.memory_mb === 'number' ? all.memory_mb : undefined,
    cpu_milli: typeof all.cpu_milli === 'number' ? all.cpu_milli : undefined,
    image: typeof all.image === 'string' ? all.image : undefined,
  }
}

export function newFrom(form: FormData): NewService {
  const limits = filled(limitsFrom(form))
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

/** Only what is different from `now`, or nothing if all is the same. */
export function editFrom(
  form: FormData,
  now: { name: string; settings: unknown },
): EditService | undefined {
  const name = text(form, 'name') ?? ''
  const [before, after] = [limitsOf(now.settings), limitsFrom(form)]
  const names = (['memory_mb', 'cpu_milli', 'image'] as const).filter(
    (limit) => before[limit] !== after[limit],
  )
  // `null` puts a limit back to its default.
  const settings = Object.fromEntries(
    names.map((limit) => [limit, after[limit] ?? null]),
  ) as unknown as EditService['settings'] // The API describes it only as an object.
  if (name === now.name && names.length === 0) return undefined
  return { ...(name !== now.name && { name }), ...(names.length > 0 && { settings }) }
}

export function openFrom(form: FormData): PublicAccess {
  const port = number(form, 'port')
  return { enabled: true, ...(port !== undefined && { port }), tls: form.get('tls') !== null }
}

/** The whole address, if the password has its usual place in it. */
export function urlWith(urlWithoutPassword: string, password: string): string | undefined {
  const place = ':PASSWORD@'
  if (!urlWithoutPassword.includes(place)) return undefined
  return urlWithoutPassword.replace(place, () => `:${encodeURIComponent(password)}@`)
}
