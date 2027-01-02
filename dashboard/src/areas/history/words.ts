const THINGS: Record<string, string> = {
  api_keys: 'API key',
  sso: 'company login',
  scim: 'company user sync',
  settings: 'settings',
  sign_in: 'sign-in',
}

const DONE: Record<string, string> = {
  add: 'added',
  approve: 'approved',
  cancel: 'canceled',
  change: 'changed',
  create: 'created',
  stop_all: 'stopped for everything in an environment',
  start_all: 'started for everything in an environment',
  create_all: 'created for everything in an environment',
  delete: 'deleted',
  delete_own: 'deleted',
  failed: 'failed',
  reject: 'rejected',
  remove: 'removed',
  rename: 'renamed',
  restart: 'restarted',
  restore: 'restored',
  resume: 'resumed',
  reveal: 'value shown',
  rollback: 'rolled back',
  shorten: 'shortened',
  update: 'changed',
}

const capital = (text: string) => text.replace(/^./, (first) => first.toUpperCase())

/** `projects.rename` as `Project renamed`. Every action works, also one that is new. */
export function actionInWords(action: string): string {
  if (action.endsWith('.refused')) return `Refused: ${plain(action.slice(0, -8))}`
  if (action.endsWith('.waiting')) return `Waits for approval: ${plain(action.slice(0, -8))}`
  return capital(plain(action))
}

function plain(action: string): string {
  const [thing = '', verb] = action.split('.')
  if (verb === undefined) return action
  const name = THINGS[thing] ?? thing.replaceAll('_', ' ').replace(/s$/, '')
  const done = DONE[verb]
  return done ? `${name} ${done}` : `${name}: ${verb.replaceAll('_', ' ')}`
}

export type Difference = { name: string; before?: string; after?: string }

/** What is different, by name. The values are exactly those of the API, as text. */
export function changes(before: unknown, after: unknown): Difference[] {
  const [old, next] = [flat(before), flat(after)]
  const names = new Set([...old.keys(), ...next.keys()])
  return [...names].flatMap((name) => {
    const [from, to] = [old.get(name), next.get(name)]
    if (from === to) return []
    return [
      {
        name,
        ...(from === undefined ? {} : { before: from }),
        ...(to === undefined ? {} : { after: to }),
      },
    ]
  })
}

function flat(value: unknown, name = '', found = new Map<string, string>()): Map<string, string> {
  if (value === null || value === undefined) return found
  if (typeof value === 'object' && !Array.isArray(value)) {
    for (const [key, inner] of Object.entries(value)) {
      flat(inner, name ? `${name}.${key}` : key, found)
    }
  } else {
    found.set(name, typeof value === 'string' ? value : JSON.stringify(value))
  }
  return found
}

export type Piece = { text: string; hidden: boolean; breaks?: boolean }

// Control and format characters, separators other than the plain space, and all others that
// browsers draw as nothing.
const HIDDEN = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]|(?! )\p{Zs}|^ +| +$/gu

/** Splits a text so that nothing in it stays unseen. An AI may have written it. */
export function exact(text: string): Piece[] {
  const pieces: Piece[] = []
  let end = 0
  for (const match of text.matchAll(HIDDEN)) {
    if (match.index > end) pieces.push({ text: text.slice(end, match.index), hidden: false })
    pieces.push(named(match[0]))
    end = match.index + match[0].length
  }
  if (end < text.length) pieces.push({ text: text.slice(end), hidden: false })
  return pieces
}

function named(found: string): Piece {
  if (found === '\n') return { text: '↵', hidden: true, breaks: true }
  if (found.startsWith(' ')) return { text: '␠'.repeat(found.length), hidden: true }
  const code = (found.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')
  return { text: `U+${code}`, hidden: true }
}
