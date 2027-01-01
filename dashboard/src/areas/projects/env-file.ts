export type Var = { name: string; value: string }

/** Reads the text of a `.env` file. `problem` never holds a value, because it may be secret. */
export function readEnvFile(text: string): { vars: Var[]; problem?: string } {
  const found = new Map<string, string>()
  const lines = text.replaceAll('\r\n', '\n').split('\n')
  for (let at = 0; at < lines.length; at++) {
    const line = lines[at]!
    if (/^\s*(#|$)/.test(line)) continue
    const where = `Line ${at + 1}`
    const parts = /^\s*(?:export\s+)?([^\s=]+)\s*=(.*)$/.exec(line)
    if (!parts) return { vars: [], problem: `${where} is not NAME=value.` }
    const name = parts[1]!
    let rest = parts[2]!.trimStart()
    if (!/^[A-Za-z_][\w.-]*$/.test(name)) {
      const why = 'a name has only letters, digits, _, . and -, and starts with a letter or _.'
      return { vars: [], problem: `${where}: ${why}` }
    }
    const quote = rest[0]
    if (quote !== '"' && quote !== "'" && quote !== '`') {
      // Only a # after a space starts a comment, so a password or a color can begin with one.
      found.set(name, parts[2]!.replace(/\s#.*$/, '').trim())
      continue
    }
    let end = closing(rest, quote)
    while (end < 0 && at + 1 < lines.length) {
      rest += `\n${lines[++at]}`
      end = closing(rest, quote)
    }
    if (end < 0) return { vars: [], problem: `${where}: the quote is never closed.` }
    if (!/^\s*(#|$)/.test(rest.slice(end + 1))) {
      return { vars: [], problem: `${where}: there is text after the closing quote.` }
    }
    const inside = rest.slice(1, end)
    found.set(name, quote === '"' ? unescape(inside) : inside)
  }
  return { vars: [...found].map(([name, value]) => ({ name, value })) }
}

/** Where the quote at the start is closed, or -1. */
function closing(text: string, quote: string): number {
  for (let at = 1; at < text.length; at++) {
    if (text[at] === quote) return at
    if (text[at] === '\\' && quote === '"') at++
  }
  return -1
}

const unescape = (text: string) =>
  text.replace(/\\(["\\nrt$])/g, (_, letter: string) => {
    return { n: '\n', r: '\r', t: '\t' }[letter] ?? letter
  })

/** Writes one line that `readEnvFile` reads as the same. */
export const envLine = ({ name, value }: Var) =>
  `${name}="${value
    .replaceAll('\\', '\\\\')
    .replaceAll('"', '\\"')
    .replaceAll('\n', '\\n')
    .replaceAll('\r', '\\r')}"`
