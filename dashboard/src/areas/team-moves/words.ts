import { screenOf } from '../map/facts'

/** What the clean-up does, for the person who starts it. */
export function cleanUp({ versions, networks }: { versions: number; networks: number }) {
  const texts: string[] = []
  if (versions > 0) {
    const what = versions === 1 ? '1 earlier version is' : `${versions} earlier versions are`
    const they = versions === 1 ? 'it holds' : 'they hold'
    texts.push(
      `${what} removed, because ${they} env vars of the old team. Nobody can go back to ${versions === 1 ? 'it' : 'them'}.`,
    )
  }
  if (networks > 0) {
    texts.push(
      'Its apps and databases get a new network that cannot reach the private network of the server. They go on running, but lose their connections for a few seconds.',
    )
  }
  return texts
}

type Named = { id: string; kind: string; name: string }

/** Makes the names of a project's services in a sentence links to their settings. */
export function withLinks(text: string, projectId: string, services: Named[]) {
  const parts: { text: string; to?: string }[] = []
  let done = 0
  for (const found of text.matchAll(/"([^"]+)"(?! \(in the bin\))/g)) {
    const [service, ...more] = services.filter(({ name }) => name === found[1])
    const screen = service && screenOf(projectId, service)
    if (!screen || more.length > 0) continue
    parts.push({ text: text.slice(done, found.index + 1) })
    parts.push({ text: service.name, to: `${screen}/settings` })
    done = found.index + 1 + service.name.length
  }
  return [...parts, { text: text.slice(done) }]
}
