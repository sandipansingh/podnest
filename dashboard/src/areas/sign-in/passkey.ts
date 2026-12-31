import { ApiError, client } from '../../api/client'

/** Browsers offer passkeys only over https, and old ones cannot read the server's JSON. */
export const hasPasskeys = () =>
  typeof PublicKeyCredential !== 'undefined' &&
  'parseRequestOptionsFromJSON' in PublicKeyCredential &&
  'parseCreationOptionsFromJSON' in PublicKeyCredential

/** What the person can do about an error, in our own words and not those of the browser. */
export function explain(error: unknown): Error {
  if (error instanceof ApiError) return error
  const name = error instanceof DOMException ? error.name : ''
  if (name === 'NotAllowedError' || name === 'AbortError') {
    return new Error('The passkey was not confirmed. Try again.')
  }
  if (name === 'InvalidStateError') return new Error('This device already has a passkey for you.')
  if (name === 'SecurityError') {
    return new Error('Passkeys only work at the address that was set up for this dashboard.')
  }
  return new Error('Your browser could not use a passkey. Try another way.')
}

const json = (credential: Credential | null) => {
  if (!(credential instanceof PublicKeyCredential)) throw new DOMException('', 'NotAllowedError')
  return credential.toJSON()
}

/** Signs in with a passkey of this device, and gives the ID of the person. */
export async function signInWithPasskey(): Promise<string> {
  try {
    const { id, options } = (await client.POST('/sign-in/passkey/start')).data!
    const { publicKey } = options as { publicKey: PublicKeyCredentialRequestOptionsJSON }
    const credential = json(
      await navigator.credentials.get({
        publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey),
      }),
    )
    const body = { challenge_id: id, credential }
    return (await client.POST('/sign-in/passkey', { body })).data!.user_id
  } catch (error) {
    throw explain(error)
  }
}

/** Makes a passkey on this device, for `POST /me/passkeys`. */
export async function makePasskey(options: unknown) {
  try {
    const { publicKey } = options as { publicKey: PublicKeyCredentialCreationOptionsJSON }
    return json(
      await navigator.credentials.create({
        publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey),
      }),
    )
  } catch (error) {
    throw explain(error)
  }
}
