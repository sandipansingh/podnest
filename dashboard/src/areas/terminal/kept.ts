/** The terminal of an app that this browser tab has open, or left a moment ago. */
export type Kept = {
  /** What the server knows it by, together with the session. */
  name: string
  container: string
}

/** How long the server keeps one that nobody looks at. */
export const KEPT_FOR_MS = 2 * 60 * 1000

const place = (serviceId: string) => `podnest-terminal-${serviceId}`

/** Random, also on a page without HTTPS, where `crypto.randomUUID` does not exist. */
export function newName() {
  const bytes = crypto.getRandomValues(new Uint8Array(16))
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

export function keptOf(serviceId: string): Kept | undefined {
  try {
    return JSON.parse(sessionStorage.getItem(place(serviceId)) ?? 'null') ?? undefined
  } catch {
    return undefined
  }
}

/** Without `kept`, there is none any more. */
export function keep(serviceId: string, kept?: Kept) {
  try {
    if (kept) sessionStorage.setItem(place(serviceId), JSON.stringify(kept))
    else sessionStorage.removeItem(place(serviceId))
  } catch {
    // The browser saves nothing. Then it only comes back after a lost connection.
  }
}
