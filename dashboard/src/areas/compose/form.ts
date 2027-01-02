import type { BaseImage, BuildPlace, EditCompose, Service, SourceSpec, Web } from '../../api/schema'
import { readName } from '../domains/host'
import { baseImagesOf, editOf as editOfApp, type Form, inOrder } from '../projects/settings'

/** What `Service.settings` holds for a Compose project. */
export type ComposeSettings = {
  path?: string | null
  web: Web[]
  open_ports: boolean
  server_folders: string[]
  /** IDs of connections. Left out if there are none. */
  registries?: string[]
  /** Left out if there are none. */
  base_images?: BaseImage[]
  /** Left out if it is Podnest's own server. */
  build_on?: BuildPlace
  memory_mb: number
  timeout_seconds: number
  stopped: boolean
}

export const settingsOf = (service: Service) => service.settings as unknown as ComposeSettings

/** One page that visitors can open, as a person writes it. */
export type PageRow = { service: string; port: string; host: string; path: string; https?: boolean }
/** A file next to the Compose file. */
export type FileRow = { path: string; text: string }

export const pageRows = (web: Web[]): PageRow[] =>
  web.map(({ service, port, host, path, https }) => ({
    service,
    port: String(port),
    host: host ?? '',
    path: path ?? '/',
    ...(https && { https }),
  }))

/** The domain as it is saved under Domains. One that is wrong stays, and the server says so. */
export const hostOf = (typed: string) => readName(typed).host ?? typed.trim()

export const pagesOf = (rows: PageRow[]): Web[] =>
  rows
    .filter((row) => row.service.trim() || row.port.trim())
    .map((row) => ({
      service: row.service.trim(),
      port: Number(row.port),
      host: hostOf(row.host) || null,
      path: row.path.trim() || '/',
      ...(row.https && { https: true }),
    }))

export const linesOf = (text: string) =>
  text
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)

/** `problem` never holds the text of a file, because it may be secret. */
export function filesOf(rows: FileRow[]): { files: Record<string, string>; problem?: string } {
  const files: Record<string, string> = {}
  for (const row of rows) {
    const path = row.path.trim()
    if (!path && !row.text) continue
    if (!path) return { files: {}, problem: 'A file has no path.' }
    if (Object.hasOwn(files, path)) {
      return { files: {}, problem: `The file ${path} is there twice.` }
    }
    files[path] = row.text
  }
  return { files }
}

/** The text of a field as it is, because spaces at the start of a line have a meaning in YAML. */
export const textOf = (form: HTMLFormElement, name: string) =>
  String(new FormData(form).get(name) ?? '')

/** The settings that a pasted file and one from Git have in common. */
export const choicesOf = (form: Form, pages: PageRow[], registries: string[]) => ({
  web: pagesOf(pages),
  registries,
  // Without their fields, naming them would delete the saved ones.
  base_images: baseImagesOf(form),
  open_ports: form.open_ports === 'on',
  server_folders: linesOf(form.server_folders ?? ''),
  memory_mb: Number(form.memory_mb),
  timeout_seconds: Number(form.timeout_seconds),
})

/** The pasted file as it was shown, and as it is now. */
export type Pasted = {
  compose: string
  files: Record<string, string>
  shown: { compose: string; files: Record<string, string> }
}

/** The request for what changed, or nothing. */
export function editOf(
  service: Service,
  form: Form,
  pages: PageRow[],
  registries: string[],
  pasted?: Pasted,
): EditCompose | undefined {
  const saved = settingsOf(service)
  const edit: EditCompose = {}
  if (form.name && form.name !== service.name) edit.name = form.name
  const next = choicesOf(form, pages, registries)
  if (!same(next.web, pagesOf(pageRows(saved.web)))) edit.web = next.web
  if (!same(next.registries, saved.registries ?? [])) edit.registries = next.registries
  if (next.base_images && !same(next.base_images, inOrder(saved.base_images ?? []))) {
    edit.base_images = next.base_images
  }
  if (next.open_ports !== saved.open_ports) edit.open_ports = next.open_ports
  if (form.server_folders !== undefined && !same(next.server_folders, saved.server_folders)) {
    edit.server_folders = next.server_folders
  }
  if (next.memory_mb !== saved.memory_mb) edit.memory_mb = next.memory_mb
  if (next.timeout_seconds !== saved.timeout_seconds) edit.timeout_seconds = next.timeout_seconds

  // Without its field, there is nothing to choose from.
  const build_on = form.build_on as BuildPlace | undefined
  if (build_on && build_on !== (saved.build_on ?? 'server')) edit.build_on = build_on

  if (form.repo !== undefined) {
    if ((form.path ?? '') !== (saved.path ?? '')) edit.path = form.path ?? ''
    const { repo, branch, root_dir, deploy_on, tag_pattern, watch_paths } = form
    const fields = { repo, branch, root_dir, deploy_on, tag_pattern, watch_paths }
    const source = editOfApp(service, fields)?.source
    if (source) edit.source = source
  }
  if (pasted) {
    const compose = plain(pasted.compose)
    if (compose !== plain(pasted.shown.compose)) edit.compose = compose
    if (!same(plainAll(pasted.files), plainAll(pasted.shown.files))) {
      edit.files = plainAll(pasted.files)
    }
  }
  return Object.keys(edit).length > 0 ? edit : undefined
}

/** The request for a file that comes from another place from now on, and for what else changed. */
export function moveOf(
  service: Service,
  form: Form,
  pages: PageRow[],
  registries: string[],
  to: { source: SourceSpec } | { compose: string; files: Record<string, string> },
): EditCompose {
  const { repo: _, branch: _b, root_dir: _r, path, ...rest } = form
  const edit = editOf(service, rest, pages, registries)
  return 'source' in to
    ? { ...edit, source: to.source, path: path ?? '' }
    : { ...edit, compose: plain(to.compose), files: plainAll(to.files) }
}

/** A text field in a form gives `\r\n`, and a script with that does not run. */
const plain = (text: string) => text.replaceAll('\r\n', '\n')

const plainAll = (files: Record<string, string>) =>
  Object.fromEntries(
    Object.keys(files)
      .toSorted()
      .map((path) => [path, plain(files[path]!)]),
  )

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b)
