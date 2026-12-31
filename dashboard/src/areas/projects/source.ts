import type { Connection, Repo, SourceSpec } from '../../api/schema'

/**
 * Where the code is, from what someone wrote or pasted: `owner/name`, or the address of a repo, also
 * of one branch or folder on GitHub. The server checks the result.
 */
export function gitSource(written: string): SourceSpec {
  const text = written.trim()
  const short = /^([\w-][\w.-]*\/[\w-][\w.-]*)$/.exec(text)
  if (short) return { kind: 'github', repo: withoutEnd(short[1]!) }

  const web =
    /^(?:https?:\/\/)?(?:www\.)?github\.com\/([^/\s]+\/[^/\s]+)(?:\/tree\/([^/\s]+)(?:\/(\S+?))?)?\/?$/i
  const ssh = /^git@github\.com:([^/\s]+\/[^/\s]+)$/i
  const found = web.exec(text) ?? ssh.exec(text)
  if (!found) return { kind: 'git', repo: text }
  const [, repo, branch, folder] = found
  return {
    kind: 'github',
    repo: withoutEnd(repo!),
    ...(branch && { branch }),
    ...(folder && { root_dir: folder }),
  }
}

const withoutEnd = (repo: string) => repo.replace(/\.git$/, '')

/** Where the code comes from, in a few words. */
export function sourceName(source: SourceSpec | null | undefined): string {
  if (!source) return 'No code yet'
  if (source.kind === 'upload') return 'Uploaded from a computer'
  return source.repo ?? 'No code yet'
}

/** The same for a repo that a connection reads. `repos` is what the connection can see. */
export function connectedSource(
  written: string,
  connection: Pick<Connection, 'id' | 'provider'>,
  repos: Repo[],
): SourceSpec {
  // Only GitHub repos are saved by their name. The other hosts need the whole address.
  const known = repos.find((repo) => repo.name === written.trim())
  const source =
    known && connection.provider !== 'github'
      ? { kind: 'git' as const, repo: known.url }
      : gitSource(written)
  return { ...source, connection_id: connection.id }
}
