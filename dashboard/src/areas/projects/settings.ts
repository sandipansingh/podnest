import type {
  AppSettings,
  BaseImage,
  BuildMethod,
  BuildPlace,
  EditService,
  PrivateSubmodule,
  Service,
  SourceSpec,
} from '../../api/schema'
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
  const old = app.settings as Partial<AppSettings>
  const saved: Record<string, unknown> = {
    copies: 1,
    ...old,
    base_images: inOrder(old.base_images ?? []),
    submodules: byRepo(old.submodules ?? []),
  }
  const changed = Object.entries(settingsOf(form)).filter(([name, value]) => {
    // A switch that is off is not in the form, and off is the default.
    return !same(value, saved[name] || null)
  })
  if (changed.length > 0) edit.settings = Object.fromEntries(changed) as EditService['settings']
  return Object.keys(edit).length > 0 ? edit : undefined
}

/**
 * Empty fields are `null`, which means the default. Without their fields, private base images and
 * submodules are left out, because naming them would delete the saved ones. So is who can open the
 * app, which would open a private one to everyone. The Docker options have a form of their own.
 */
export function settingsOf(form: Form) {
  const number = (text?: string) => (text ? Number(text) : null)
  const cores = number(form.cpu_milli)
  const base_images = baseImagesOf(form)
  const submodules = submodulesOf(form)
  return {
    ...(base_images && { base_images }),
    // One choice for people, and two settings.
    ...(form.reach && {
      reach: form.reach === 'jobs' ? 'nobody' : form.reach,
      only_jobs: form.reach === 'jobs' ? true : null,
    }),
    ...(submodules && { submodules }),
    ...(form.copies && { copies: Number(form.copies) }),
    ...(form.most_copies !== undefined && { most_copies: number(form.most_copies) }),
    build: buildOf(form),
    build_on: placeOf(form.build_on),
    start_arguments: form.start_arguments || null,
    install_command: form.install_command || null,
    build_command: form.build_command || null,
    output_dir: form.output_dir || null,
    patch: form.patch || null,
    start_command: form.start_command || null,
    before_live_command: form.before_live_command || null,
    before_live_minutes: number(form.before_live_minutes),
    after_live_command: form.after_live_command || null,
    port: number(form.port),
    https_inside: form.https_inside ? true : null,
    health_path: form.health_path || null,
    health_timeout_seconds: number(form.health_timeout_seconds),
    memory_mb: number(form.memory_mb),
    save_database: form.save_database ? true : null,
    newest_build_only: form.newest_build_only ? true : null,
    keep_git: form.keep_git ? true : null,
    stop_first: form.stop_first ? true : null,
    ...(form.deploy_on !== undefined && {
      deploy_by_hand: form.deploy_on === 'hand' ? true : null,
    }),
    undo_on_errors: form.undo_on_errors ? true : null,
    grpc: form.grpc ? true : null,
    // People think in cores, the API in thousandths of one.
    cpu_milli: cores === null ? null : Math.round(cores * 1000),
  } satisfies {
    [
      name in Exclude<
        keyof AppSettings,
        | 'base_images'
        | 'submodules'
        | 'copies'
        | 'most_copies'
        | 'reach'
        | 'only_jobs'
        | 'deploy_by_hand'
        | 'docker'
      >
    ]: unknown
  }
}

const placeOf = (text?: string): BuildPlace =>
  text === 'github' || text === 'build_server' ? text : 'server'

/** Each connection has its own field, with one image on each line. */
export const BASE_IMAGES = 'base_images:'

export function baseImagesOf(form: Form): BaseImage[] | undefined {
  const images = linesOfEach(form, BASE_IMAGES)
  return images && inOrder(images.map(([connection_id, image]) => ({ image, connection_id })))
}

/** Each connection has its own field, with one repository on each line. */
export const SUBMODULES = 'submodules:'

function submodulesOf(form: Form): PrivateSubmodule[] | undefined {
  const repos = linesOfEach(form, SUBMODULES)
  return repos && byRepo(repos.map(([connection_id, repo]) => ({ repo, connection_id })))
}

const byRepo = (all: PrivateSubmodule[]) =>
  all.toSorted((a, b) => (a.repo < b.repo ? -1 : a.repo > b.repo ? 1 : 0))

/** The lines in the fields of all connections, each with its connection. */
function linesOfEach(form: Form, prefix: string): [string, string][] | undefined {
  const fields = Object.entries(form).filter(([name]) => name.startsWith(prefix))
  if (fields.length === 0) return undefined
  return fields.flatMap(([name, text = '']) =>
    linesOf(text).map((line): [string, string] => [name.slice(prefix.length), line]),
  )
}

export const inOrder = (images: BaseImage[]) =>
  images.toSorted((a, b) => (a.image < b.image ? -1 : a.image > b.image ? 1 : 0))

const linesOf = (text: string) =>
  text
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line !== '')

function buildOf({ method, build: path = '', single_page, stage }: Form): BuildMethod {
  if (method === 'dockerfile') return { method, path, ...(stage && { stage }) }
  if (method === 'static') {
    return { method, dir: path, ...(single_page && { single_page: true }) }
  }
  const plain = ['railpack', 'nixpacks', 'heroku', 'paketo'] as const
  return { method: plain.find((name) => name === method) ?? 'auto' }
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
  // By hand, the rest stays for when somebody changes it back.
  if (form.deploy_on !== undefined && form.deploy_on !== 'hand') {
    next.tag_pattern = form.deploy_on === 'tag' ? form.tag_pattern || null : null
  }
  if (form.watch_paths !== undefined) {
    next.watch_paths = linesOf(form.watch_paths)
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
