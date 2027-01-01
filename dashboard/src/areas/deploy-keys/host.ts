/** Where a person adds a deploy key. Only for GitHub, because other hosts move that page around. */
export function keyPageOf(repo: string): string | undefined {
  const name = /^(?:ssh:\/\/)?git@github\.com[:/]([\w-]+\/[\w.-]+)$/i.exec(repo)?.[1]
  return name && `https://github.com/${name.replace(/\.git$/, '')}/settings/keys`
}
