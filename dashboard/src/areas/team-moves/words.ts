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
