/** What a form has in its field `dockerfile`, if that is a new text. It is never trimmed. */
export function newText(written: unknown, shown: string | undefined): string | undefined {
  if (typeof written !== 'string') return undefined
  return written === shown?.replace(/\r\n?/g, '\n') ? undefined : written
}
