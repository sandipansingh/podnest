import type { AppSettings, BuildMethod, EditService, Service, SourceSpec } from '../../api/schema'
import { gitSource } from './source'

/** What the person wrote, by the name of the field. */
export type Form = Record<string, string | undefined>

export const formOf = (element: HTMLFormElement): Form => textsOf(new FormData(element))

export const textsOf = (data: FormData): Form =>
  Object.fromEntries(
    [...data].flatMap(([name, value]) => {
      if (typeof value !== 'string') return []
      const text = value.trim()
      // Spaces at the start and end of a patch have a meaning.
      return [[name, name === 'patch' && text ? value : text]]
    }),
  )

/** The request for what changed in the settings of an app, or nothing. */
export function editOf(app: Service, form: Form): EditService | undefined {
  const edit: EditService = {}
  if (form.name && form.name !== app.name) edit.name = form.name
  const source = app.source && sourceOf(app.source, form)
  if (source && !same(source, app.source)) edit.source = source
  const saved = app.settings as Record<string, unknown>
  const changed = Object.entries(settingsOf(form)).filter(([name, value]) => {
    // A switch that is off is not in the form, and off is the default.
    return !same(value, saved[name] || null)
  })
  if (changed.length > 0) edit.settings = Object.fromEntries(changed) as EditService['settings']
  return Object.keys(edit).length > 0 ? edit : undefined
}

/**
 * Empty fields are `null`, which means the default. Private base images have no fields here yet, and
 * naming them would delete the saved ones.
 */
export function settingsOf(form: Form) {
  const number = (text?: string) => (text ? Number(text) : null)
  const cores = number(form.cpu_milli)
  return {
    build: buildOf(form.method ?? 'auto', form.build ?? ''),
    build_on: form.build_on === 'github' ? 'github' : 'server',
    patch: form.patch || null,
    start_command: form.start_command || null,
    before_live_command: form.before_live_command || null,
    port: number(form.port),
    health_path: form.health_path || null,
    health_timeout_seconds: number(form.health_timeout_seconds),
    memory_mb: number(form.memory_mb),
    save_database: form.save_database ? true : null,
    // People think in cores, the API in thousandths of one.
    cpu_milli: cores === null ? null : Math.round(cores * 1000),
  } satisfies { [name in keyof Omit<AppSettings, 'base_images'>]: unknown }
}

export function buildOf(method: string, path: string): BuildMethod {
  if (method === 'dockerfile') return { method, path }
  if (method === 'static') return { method, dir: path }
  return { method: method === 'railpack' ? method : 'auto' }
}

function sourceOf(saved: SourceSpec, form: Form): SourceSpec {
  const next = { ...saved }
  if (form.repo !== undefined && form.repo !== saved.repo) {
    const isName = !/[:@]/.test(form.repo)
    if (saved.kind === 'image' || (saved.connection_id && saved.kind === 'git' && isName)) {
      next.repo = form.repo
    } else {
      const { kind, repo } = gitSource(form.repo)
      // A connection is for one host, and its token must not go to another one.
      if (kind !== saved.kind || (kind === 'git' && hostOf(repo) !== hostOf(saved.repo))) {
        next.connection_id = null
      }
      Object.assign(next, { kind, repo })
    }
  }
  if (form.connection_id !== undefined) next.connection_id = form.connection_id || null
  if (form.branch !== undefined) next.branch = form.branch || null
  if (form.root_dir !== undefined) next.root_dir = form.root_dir
  if (form.deploy_on !== undefined) {
    next.tag_pattern = form.deploy_on === 'tag' ? form.tag_pattern || null : null
  }
  if (form.watch_paths !== undefined) {
    const lines = form.watch_paths.split('\n').map((line) => line.trim())
    next.watch_paths = lines.filter((line) => line !== '')
  }
  return next
}

/** With `https://` or `ssh://` and the port, because those are part of where a token goes. */
function hostOf(repo?: string | null): string | undefined {
  if (!repo) return undefined
  const short = /^[^@/]+@([^/:]+):(?!\/\/)/.exec(repo)
  if (short) return `ssh://${short[1]}`
  const url = URL.canParse(repo) ? new URL(repo) : undefined
  return url && `${url.protocol}//${url.host}`
}

/** The same content. The order of names does not count. `null` and an empty list are like left out. */
function same(a: unknown, b: unknown): boolean {
  if (!isObject(a) || !isObject(b)) return plain(a) === plain(b)
  const names = new Set([...Object.keys(a), ...Object.keys(b)])
  return [...names].every((name) => same(a[name], b[name]))
}

const plain = (value: unknown) =>
  Array.isArray(value) && value.length === 0 ? null : (value ?? null)

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null
