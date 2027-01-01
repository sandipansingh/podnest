import { useSearch } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Connection, Project, SourceSpec } from '../../api/schema'
import { Field } from '../../ui'
import { Account } from '../projects/NewApp'
import type { Form } from '../projects/settings'
import { connectedSource, gitSource, isOverSsh } from '../projects/source'

/** The fields that say which repository a Compose file comes from. */
export const REPOSITORY = ['repo', 'branch', 'root_dir', 'path']

/** The connections that can read code for a project, and the chosen one. */
export function useGit(project: Project) {
  // Set when somebody comes back from connecting their GitHub.
  const search: { connection?: string } = useSearch({ strict: false })
  const [chosen, choose] = useState(search.connection ?? '')
  const [written, write] = useState('')
  const connections = api.useQuery('get', '/connections', { params: { query: { limit: 100 } } })
  const usable = connections.data?.items.filter(
    (one) => one.kind === 'git' && one.team_id === project.team_id,
  )
  const connection = usable?.find((one) => one.id === chosen)
  return {
    cameBack: search.connection !== undefined,
    usable: usable ?? [],
    connection,
    choose,
    write,
    /** Whether the address that somebody types needs a deploy key. */
    overSsh: !connection && isOverSsh(gitSource(written)),
  }
}

/** What the fields say, as the server wants it. */
export function sourceOf(form: Form, connection: Connection | undefined): SourceSpec {
  const repo = form.repo ?? ''
  const found = connection ? connectedSource(repo, connection) : gitSource(repo)
  return {
    ...found,
    branch: form.branch || found.branch || null,
    root_dir: form.root_dir || found.root_dir || '',
  }
}

type Props = {
  project: Project
  /** The page to come back to from GitHub. */
  here: string
  git: ReturnType<typeof useGit>
  error: unknown
}

export function Repository({ project, here, git, error }: Props) {
  const { usable, connection, choose, write } = git
  const repos = api.useQuery(
    'get',
    '/connections/{id}/repos',
    { params: { path: { id: connection?.id ?? '' } } },
    { enabled: connection !== undefined },
  )
  return (
    <>
      <Account
        project={project}
        here={here}
        connections={usable}
        chosen={connection?.id ?? ''}
        choose={choose}
      />
      <Field
        label="Repository"
        name="repo"
        required
        autoCapitalize="none"
        onInput={(event) => write(event.currentTarget.value)}
        suggestions={repos.data?.items.map(({ name }) => name) ?? []}
        placeholder="https://github.com/owner/name"
        hint="An address, or owner/name for GitHub."
        error={error}
      />
    </>
  )
}
