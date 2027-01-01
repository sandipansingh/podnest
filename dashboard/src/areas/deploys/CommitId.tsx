type Props = { of: { commit_sha?: string | null; commit_url?: string | null } }

/** The start of a commit's ID. It leads to the commit, if Podnest knows where that is. */
export function CommitId({ of: { commit_sha, commit_url } }: Props) {
  if (!commit_sha) return null
  const id = <code className="font-mono">{commit_sha.slice(0, 7)}</code>
  if (!commit_url) return id
  return (
    <a
      href={commit_url}
      target="_blank"
      rel="noreferrer"
      aria-label={`Commit ${commit_sha.slice(0, 7)} at your Git host`}
      // Some rows are one large link, and this one lies above it.
      className="relative z-1 underline decoration-line-strong underline-offset-2 hover:decoration-current"
    >
      {id}
    </a>
  )
}
