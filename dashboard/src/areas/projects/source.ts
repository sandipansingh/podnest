import type { Connection, SourceSpec } from '../../api/schema'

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
  const found = web.exec(text)
  if (!found) return { kind: 'git', repo: text }
  const [, repo, branch, folder] = found
  return {
    kind: 'github',
    repo: withoutEnd(repo!),
    ...(branch && { branch }),
    ...(folder && { root_dir: folder }),
  }
}

/** Whether only a deploy key opens it. A connection signs in on its own. */
export function isOverSsh(source: SourceSpec | null | undefined): boolean {
  if (source?.kind !== 'git' || source.connection_id) return false
  return /^(ssh:\/\/|[^/:@\s]+@[^/:\s]+:)/.test(source.repo ?? '')
}

const withoutEnd = (repo: string) => repo.replace(/\.git$/, '')

/** Where the code comes from, in a few words. */
export function sourceName(source: SourceSpec | null | undefined): string {
  if (!source) return 'No code yet'
  if (source.kind === 'upload') return 'Uploaded from a computer'
  if (source.kind === 'inline') return 'A pasted Dockerfile'
  return source.repo ?? 'No code yet'
}

/** The same for a repo that a connection reads. The server knows those by their name. */
export function connectedSource(
  written: string,
  { id, provider }: Pick<Connection, 'id' | 'provider'>,
): SourceSpec {
  const source =
    provider === 'github' ? gitSource(written) : { kind: 'git' as const, repo: written.trim() }
  return { ...source, connection_id: id }
}
