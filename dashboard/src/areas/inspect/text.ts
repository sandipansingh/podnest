/** The server takes no larger file. */
export const LARGEST_FILE = 5 * 1024 * 1024
/** More makes the text field slow. */
export const LARGEST_TEXT = 512 * 1024

export type Text = { text: string; lineEnd: '\n' | '\r\n' }

/**
 * The text in a file, or nothing if changing it in a text field would damage it: it is no text, or
 * its line ends would not survive, because a text field only knows one kind.
 */
export function readText(bytes: Uint8Array): Text | undefined {
  let raw: string
  try {
    raw = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes)
  } catch {
    return undefined
  }
  if (raw.includes('\0')) return undefined
  const text = raw.replaceAll('\r\n', '\n')
  if (text.includes('\r')) return undefined
  const lineEnd = raw === text ? '\n' : '\r\n'
  return raw === text.replaceAll('\n', lineEnd) ? { text, lineEnd } : undefined
}

export const writeText = ({ text, lineEnd }: Text) =>
  new TextEncoder().encode(text.replaceAll('\n', lineEnd))

export function toBase64(bytes: Uint8Array): string {
  const parts: string[] = []
  // All at once would be too many arguments.
  for (let at = 0; at < bytes.length; at += 0x8000) {
    parts.push(String.fromCharCode(...bytes.subarray(at, at + 0x8000)))
  }
  return btoa(parts.join(''))
}
