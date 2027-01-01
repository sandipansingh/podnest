export type Var = { name: string; value: string }

/** Only what `readEnvFile` needs. `as` says what the quotes around it allow. */
type Raw = { text: string; as: 'plain' | 'double' | 'literal' }

export type Read = {
  vars: Var[]
  problem?: string
  /** The names whose value got the value of another one. */
  filled: string[]
  /** The names in `${NAME}` that have no value in this text, or lead in a circle. They stay. */
  missing: string[]
}

/**
 * Reads the text of a `.env` file. `${NAME}` becomes the value of that name in the same text, but
 * not in single quotes, and not after a backslash. `$NAME` stays, because passwords can hold a `$`.
 * `problem` never holds a value, because it may be secret.
 */
export function readEnvFile(text: string): Read {
  const found = new Map<string, Raw>()
  const wrong = (problem: string): Read => ({ vars: [], filled: [], missing: [], problem })
  const lines = text.replaceAll('\r\n', '\n').split('\n')
  for (let at = 0; at < lines.length; at++) {
    const line = lines[at]!
    if (/^\s*(#|$)/.test(line)) continue
    const where = `Line ${at + 1}`
    const parts = /^\s*(?:export\s+)?([^\s=]+)\s*=(.*)$/.exec(line)
    if (!parts) return wrong(`${where} is not NAME=value.`)
    const name = parts[1]!
    let rest = parts[2]!.trimStart()
    if (!/^[A-Za-z_][\w.-]*$/.test(name)) {
      const why = 'a name has only letters, digits, _, . and -, and starts with a letter or _.'
      return wrong(`${where}: ${why}`)
    }
    const quote = rest[0]
    if (quote !== '"' && quote !== "'" && quote !== '`') {
      // Only a # after a space starts a comment, so a password or a color can begin with one.
      found.set(name, { text: parts[2]!.replace(/\s#.*$/, '').trim(), as: 'plain' })
      continue
    }
    let end = closing(rest, quote)
    while (end < 0 && at + 1 < lines.length) {
      rest += `\n${lines[++at]}`
      end = closing(rest, quote)
    }
    if (end < 0) return wrong(`${where}: the quote is never closed.`)
    if (!/^\s*(#|$)/.test(rest.slice(end + 1))) {
      return wrong(`${where}: there is text after the closing quote.`)
    }
    found.set(name, { text: rest.slice(1, end), as: quote === '"' ? 'double' : 'literal' })
  }
  return fill(found)
}

const NAME = String.raw`\$\{([A-Za-z_][\w.-]*)\}`
/** In double quotes a backslash also means a new line and more. Without quotes only `\${` counts. */
const PARTS = {
  plain: new RegExp(String.raw`\\(\$)(?=\{)|${NAME}`, 'g'),
  double: new RegExp(String.raw`\\(["\\nrt$])|${NAME}`, 'g'),
}

function fill(found: Map<string, Raw>): Read {
  const done = new Map<string, string>()
  const filled = new Set<string>()
  const missing = new Set<string>()
  const namesIn = ({ text, as }: Raw) =>
    as === 'literal' ? [] : [...text.matchAll(PARTS[as])].flatMap((part) => part[2] ?? [])
  const leadsTo = (from: string, to: string) => {
    const seen = new Set([from])
    for (const name of seen) {
      if (name === to) return true
      const raw = found.get(name)
      if (raw) namesIn(raw).forEach((next) => seen.add(next))
    }
    return false
  }
  const value = (name: string): string => {
    const known = done.get(name)
    if (known !== undefined) return known
    const { text, as } = found.get(name)!
    if (as === 'literal') return text
    const full = text.replace(PARTS[as], (whole, letter?: string, other?: string) => {
      if (!other) return { n: '\n', r: '\r', t: '\t' }[letter!] ?? letter!
      if (!found.has(other) || leadsTo(other, name)) {
        missing.add(other)
        return whole
      }
      filled.add(name)
      return value(other)
    })
    done.set(name, full)
    return full
  }
  const vars = [...found.keys()].map((name) => ({ name, value: value(name) }))
  return { vars, filled: [...filled], missing: [...missing] }
}

/** Where the quote at the start is closed, or -1. */
function closing(text: string, quote: string): number {
  for (let at = 1; at < text.length; at++) {
    if (text[at] === quote) return at
    if (text[at] === '\\' && quote === '"') at++
  }
  return -1
}

/** Writes one line that `readEnvFile` reads as the same. */
export const envLine = ({ name, value }: Var) =>
  `${name}="${value
    .replaceAll('\\', '\\\\')
    .replaceAll('"', '\\"')
    .replaceAll('${', '\\${')
    .replaceAll('\n', '\\n')
    .replaceAll('\r', '\\r')}"`
