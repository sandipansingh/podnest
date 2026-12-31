import type { Provider, ProviderField, SignInProviderSettings } from '../../api/schema'

/** What is typed into the fields, by the field's ID. */
export type Entered = Record<string, string | null>

/** OpenID Connect in general belongs to the company login of a team. */
export const signInKinds = (providers: Provider[]) =>
  providers
    .filter(({ kind, id }) => kind === 'sign_in' && id !== 'oidc')
    .toSorted((a, b) => a.name.localeCompare(b.name))

/** The same as `callback_url` of the server, which only gives it for a provider that is on. */
export const returnAddress = (domain: string, provider: string) =>
  `https://${domain}/api/v1/sign-in/with/${provider}/callback`

/** The secret one stays on the server, so its field starts empty. */
export const startsAt = (fields: ProviderField[], saved?: SignInProviderSettings): Entered =>
  Object.fromEntries(
    fields.filter(({ secret }) => !secret).map(({ id }) => [id, saved?.settings[id] ?? '']),
  )

/**
 * All settings, as the server wants them. `moved` means that a saved provider becomes another app,
 * so the accounts of people end and the secret must be typed again.
 */
export function toSend(fields: ProviderField[], values: Entered, saved?: SignInProviderSettings) {
  const settings: Record<string, string> = {}
  let moved = false
  for (const { id, secret } of fields) {
    const value = (values[id] ?? '').trim()
    if (value) settings[id] = value
    if (saved && !secret && value !== (saved.settings[id] ?? '')) moved = true
  }
  return { settings, moved }
}
