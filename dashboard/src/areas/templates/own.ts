import type { TeamTemplateContent, TeamTemplateVariable, Web } from '../../api/schema'

/** A page of a template, as a person writes it. */
export type PageRow = { service: string; port: string; path: string }
/** What a variable gets, by its name. */
export type Wishes = Record<string, Omit<TeamTemplateVariable, 'name'>>

/** The names of all `${NAME}` in these texts, in their order and each once. */
export function namesIn(texts: string[]): string[] {
  const found = texts.flatMap((text) =>
    // `$$` is a plain dollar sign.
    [...text.replaceAll('$$', '').matchAll(/\$(?:\{([A-Za-z_]\w*)|([A-Za-z_]\w*))/g)].map(
      (one) => (one[1] ?? one[2])!,
    ),
  )
  return [...new Set(found)]
}

/** Other files have a `$name` of their own, such as nginx. Only `${NAME}` is filled in there. */
export const namesInFile = (text: string) => namesIn([text.replaceAll(/\$(?!\{)/g, '')])

const SECRET = /PASS|PWD|SECRET|TOKEN|KEY|SALT/i
const ADDRESS = /(^|_)(HOST|HOSTNAME|DOMAIN|FQDN)$/i

/** A first guess, which the person can change. */
export function guess(name: string): Wishes[string] {
  if (SECRET.test(name)) return { from: 'password' }
  if (ADDRESS.test(name) && !/^(DB|DATABASE|REDIS|SMTP|MAIL|MYSQL|POSTGRES)_/i.test(name)) {
    return { from: 'address' }
  }
  return { from: 'person', required: true }
}

/** The variables of the file, with what was chosen for each. */
export function variablesOf(names: string[], wishes: Wishes): TeamTemplateVariable[] {
  return names.map((name) => {
    const { from, value, required, service } = wishes[name] ?? guess(name)
    if (from === 'person') return { name, from, value: value || null, required: required ?? false }
    if (from === 'fixed') return { name, from, value: value ?? '' }
    if (from === 'address') return { name, from, service: service || null }
    return { name, from }
  })
}

export const wishesOf = (variables: TeamTemplateVariable[]): Wishes =>
  Object.fromEntries(variables.map(({ name, ...wish }) => [name, wish]))

export const pageRows = (web: Web[]): PageRow[] =>
  web.map(({ service, port, path }) => ({ service, port: String(port), path: path ?? '/' }))

export const webOf = (rows: PageRow[]): Web[] =>
  rows
    .filter((row) => row.service.trim() || row.port.trim())
    .map((row) => ({
      service: row.service.trim(),
      port: Number(row.port),
      path: row.path.trim() || '/',
    }))

export const EMPTY: TeamTemplateContent = { name: '', compose: '' }
