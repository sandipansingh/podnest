import type {
  ChangePreviewSettings,
  Deploy,
  NewPreviewEnvVar,
  Preview,
  PreviewEnvVar as PreviewVar,
  Service,
  SourceSpec,
} from '../../api/schema'
import { type Look, statusOf } from '../deploys/words'

export type { PreviewVar }

/** The same as `MOST_OPEN` on the server. */
export const MOST = 10

/**
 * Whether a Git host can tell Podnest about pull requests of this code. A public repo on GitHub needs
 * no connection of its own, because any GitHub connection of the team hears about it.
 */
export const canHear = (source: SourceSpec | null | undefined) =>
  source?.kind === 'github' || (source?.kind === 'git' && Boolean(source.connection_id))

/** Whether it runs an image that somebody else built. */
export const ofImage = (source: SourceSpec | null | undefined) => source?.kind === 'image'

/** When the preview of an image goes by itself. */
export const endOf = ({ closes_at }: Preview) =>
  closes_at &&
  `Removed on ${new Date(closes_at).toLocaleDateString('en', { day: 'numeric', month: 'long' })} if nobody asks again`

/** `newest` is the newest deploy of the copy. */
export function stateOf(preview: Preview, newest?: Deploy): { word: string; look: Look } {
  if (preview.needs_approval) return { word: 'Needs approval', look: 'building' }
  if (preview.data?.state === 'waiting') return { word: 'Copying data', look: 'building' }
  if (preview.data?.state === 'failed') return { word: 'No data', look: 'failed' }
  return newest ? statusOf(newest) : { word: 'Waiting', look: 'asleep' }
}

/** Whether it belongs to a branch without a pull request. */
export const isBranch = ({ pull_request }: Preview) => typeof pull_request !== 'number'

/** What a person calls it. */
export const nameOf = (preview: Preview) =>
  isBranch(preview) ? `branch ${preview.branch}` : `pull request ${preview.pull_request}`

/** The branch names of a form, one in each line. */
export const linesOf = (text: string) =>
  text
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)

const HIDEABLE = ['postgres', 'mysql', 'mariadb']

/** The databases of a project whose data the previews of this app can get. */
export const sourcesFor = (app: Service, services: Service[]) =>
  services.filter(
    ({ kind, database, server_id, environment_id }) =>
      kind === 'database' &&
      HIDEABLE.includes(database?.engine ?? '') &&
      server_id === app.server_id &&
      environment_id === app.environment_id,
  )

/** Whose change it is. The names come from the Git host, and not every host gives them. */
export function originOf({ author, from_fork, from_repo }: Preview): string {
  const by = author ? `By ${author}` : undefined
  const from = from_fork ? `from ${from_repo ?? 'another repository'}` : undefined
  const text = [by, from].filter(Boolean).join(', ')
  return text && text[0]!.toUpperCase() + text.slice(1)
}

/** What a person calls the original of a preview. */
export const thingOf = ({ kind }: Service) => (kind === 'compose' ? 'project' : 'app')

/** Why previews can change live data although they are copies. */
export const liveData = ({ kind }: Service) =>
  kind === 'compose'
    ? 'Databases in the file start empty. But if an env var holds the address of a database elsewhere, a preview can change its live data.'
    : 'This can change live data, because a preview gets the same database address.'

/** Where a preview answers. A Compose project can have several pages. */
export const urlsOf = ({ url, pages }: Preview) =>
  pages.length > 0 ? pages.map((page) => page.url) : url ? [url] : []

/** What was switched, for the offer to undo it. */
export function changedText(
  name: string,
  { on, comments, only_touched, label, any_base }: ChangePreviewSettings,
) {
  if (typeof label === 'string') {
    return label
      ? `${name} gets previews only for pull requests with the label ${label}.`
      : `${name} gets previews for pull requests with any label or none.`
  }
  if (typeof any_base === 'boolean') {
    return any_base
      ? `${name} gets previews for pull requests into any branch.`
      : `${name} gets previews only for pull requests into its own branch.`
  }
  if (typeof only_touched === 'boolean') {
    return only_touched
      ? `${name} gets previews only for pull requests that change what it watches.`
      : `${name} gets previews for all pull requests.`
  }
  const what = typeof comments === 'boolean' ? 'Comments about previews' : 'Previews'
  return `${what} of ${name} were switched ${(comments ?? on) ? 'on' : 'off'}.`
}

/** Saved ones without a value, so that the server keeps it. */
const kept = (items: PreviewVar[]): NewPreviewEnvVar[] =>
  items.map(({ name, secret, build_time }) => ({ name, secret, build_time }))

/** The whole list with these added. One with the same name is replaced. */
export const varsWith = (items: PreviewVar[], added: NewPreviewEnvVar[]) => [
  ...kept(items.filter(({ name }) => added.every((one) => one.name !== name))),
  ...added,
]

/** The whole list without this one. */
export const varsWithout = (items: PreviewVar[], name: string) =>
  kept(items.filter((item) => item.name !== name))
