import type { Connection, ConnectionKind, Provider, ProviderField } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { when } from '../teams/when'

/**
 * The kinds that can be saved here, in the order people see them. `providers` is what
 * `GET /providers` calls the kind.
 */
export const KINDS: { kind: ConnectionKind; providers: string; title: string }[] = [
  { kind: 'git', providers: 'git', title: 'Git hosts' },
  { kind: 'registry', providers: 'registries', title: 'Image registries' },
  { kind: 'dns', providers: 'dns', title: 'DNS' },
  { kind: 'cloud', providers: 'clouds', title: 'Servers to rent' },
  { kind: 'secrets', providers: 'secret_stores', title: 'Secret stores' },
  { kind: 'logs', providers: 'log_sinks', title: 'Log services' },
  { kind: 'ai', providers: 'ai', title: 'AI providers' },
]

export type Group = { kind: ConnectionKind; title: string; providers: Provider[] }

/** What can be connected, by kind. A kind without a provider is left out. */
export function groupsOf(providers: Provider[]): Group[] {
  return KINDS.map(({ kind, providers: name, title }) => ({
    kind,
    title,
    providers: providers.filter((provider) => provider.kind === name),
  })).filter((group) => group.providers.length > 0)
}

export const providerOf = (groups: Group[], kind: ConnectionKind, id: string) =>
  groups.find((group) => group.kind === kind)?.providers.find((provider) => provider.id === id)

/** Something with saved settings. A secret one has no value. */
export type Saved = { settings: { name: string; secret: boolean; value?: string | null }[] }

/** What is typed into the fields, by the field's ID. `null` means: remove what is saved. */
export type Values = Record<string, string | null>

/** The saved values. Secret ones stay on the server, so their fields start empty. */
export function savedValues(connection: Saved): Values {
  const plain = connection.settings.filter((field) => !field.secret)
  return Object.fromEntries(plain.map((field) => [field.name, field.value ?? '']))
}

export const isSaved = (connection: Saved, field: ProviderField) =>
  connection.settings.some((saved) => saved.name === field.id)

/** For a new connection. Empty fields are left out. */
export function newSettings(fields: ProviderField[], values: Values): Record<string, string> {
  const found: Record<string, string> = {}
  for (const field of fields) {
    const value = clean(field, values[field.id])
    if (value) found[field.id] = value
  }
  return found
}

/** Only the fields that change. `null` empties one. */
export function changedSettings(
  connection: Saved,
  fields: ProviderField[],
  values: Values,
): Values {
  const before = savedValues(connection)
  const changed: Values = {}
  for (const field of fields) {
    const typed = values[field.id]
    const value = clean(field, typed)
    if (field.secret) {
      // An empty field keeps what is saved.
      if (value) changed[field.id] = value
      else if (typed === null && isSaved(connection, field)) changed[field.id] = null
    } else if (value !== (before[field.id] ?? '')) {
      changed[field.id] = value || null
    }
  }
  return changed
}

/**
 * Whether the secrets must be typed again. Somebody could otherwise change the address to their
 * own server and have the saved secret sent there.
 */
export const needsSecrets = (fields: ProviderField[], changed: Values) =>
  fields.some((field) => !field.secret && field.id in changed)

/** Spaces around a value come from copying. In a secret they may belong to it. */
const clean = (field: ProviderField, value: string | null | undefined) =>
  field.secret ? (value ?? '') : (value ?? '').trim()

/** Whether Podnest can ask the provider something that changes nothing there. */
export const canTest = (kind: ConnectionKind) => kind !== 'secrets' && kind !== 'logs'

/** What to say about a connection's status. */
export function statusOf(status: string): { text: string; look: Look } {
  if (status === 'ok') return { text: 'Works', look: 'live' }
  if (status === 'unchecked') return { text: 'Not used yet', look: 'asleep' }
  return { text: 'Does not work', look: 'failed' }
}

/** Under the status of a Git connection: whether pushes arrive here. */
export function messagesOf(
  { kind, last_message_at }: Pick<Connection, 'kind' | 'last_message_at'>,
  now: number,
): string | undefined {
  if (kind !== 'git') return undefined
  if (last_message_at == null) return 'No message about a push yet'
  return `Last message ${when(last_message_at, now)}`
}

/** The address for the webhooks of a Git host, if a person has to add it there. */
export function webhookOf(
  { id, kind, provider }: Pick<Connection, 'id' | 'kind' | 'provider'>,
  dashboard: string,
): string | undefined {
  if (kind !== 'git' || provider === 'github') return undefined
  return `${dashboard}/api/v1/hooks/git/${id}`
}

/** Whether Podnest can add the webhook there by itself. */
export const makesWebhooks = ({ kind, provider }: Pick<Connection, 'kind' | 'provider'>) =>
  kind === 'git' && ['gitlab', 'gitea', 'forgejo'].includes(provider)
