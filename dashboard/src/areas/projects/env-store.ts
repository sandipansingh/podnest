import type { Provider } from '../../api/schema'

/** What a provider says about its paths. It stands in the notes of the fields of a connection. */
export function pathHelp(provider: Provider | undefined): string {
  const sentences = provider?.fields.flatMap(({ help }) => help.split(/(?<=\.)\s+(?=[A-Z])/)) ?? []
  const about = sentences.filter((text) => /\bpaths?\b|#[A-Z]/i.test(text))
  if (about.length === 0) return 'The place of the value, as the store writes it.'
  return about.join(' ').replace('Paths then look', 'Paths look')
}
