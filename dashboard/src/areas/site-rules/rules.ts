/** The lines of a text field that hold something. */
export const linesOf = (text: string) =>
  text
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)

/** Reads one `Name: value` per line, or says which line is not one. */
export function headersOf(text: string): { headers: Record<string, string> } | { wrong: string } {
  const headers = new Map<string, string>()
  for (const line of linesOf(text)) {
    const colon = line.indexOf(':')
    const name = line.slice(0, colon).trim()
    if (colon < 1 || headers.has(name)) return { wrong: line }
    headers.set(name, line.slice(colon + 1).trim())
  }
  return { headers: Object.fromEntries(headers) }
}

export const textOf = (headers: Record<string, string>) =>
  Object.entries(headers)
    .map(([name, value]) => `${name}: ${value}`)
    .join('\n')
