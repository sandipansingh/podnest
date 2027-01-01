export type Ask = {
  client_id: string
  redirect_uri: string
  state?: string
  code_challenge: string
  code_challenge_method: string
  resource?: string
}

/** What the AI app asks for, from `?ask=`. The server packs it, and checks every part of it again. */
export function askIn(search: string): Ask | undefined {
  const packed = new URLSearchParams(search).get('ask')
  if (!packed) return undefined
  let asked: URLSearchParams
  try {
    asked = new URLSearchParams(atob(packed.replaceAll('-', '+').replaceAll('_', '/')))
  } catch {
    return undefined
  }
  const text = (name: string) => asked.get(name) ?? ''
  return {
    client_id: text('client_id'),
    redirect_uri: text('redirect_uri'),
    state: asked.get('state') ?? undefined,
    code_challenge: text('code_challenge'),
    code_challenge_method: text('code_challenge_method'),
    resource: asked.get('resource') ?? undefined,
  }
}
