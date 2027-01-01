import { useState } from 'react'
import { api } from '../../api/client'
import type { Connection } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Select } from '../../ui/fields'
import { useRefresh } from '../projects/data'

/** Podnest adds the webhook at the Git host itself. It can stand inside another form. */
export function CreateWebhook({ connection }: { connection: Pick<Connection, 'id'> }) {
  const [open, setOpen] = useState(false)
  const [repo, setRepo] = useState('')
  const refresh = useRefresh()
  const params = { path: { id: connection.id } }
  const repos = api.useQuery(
    'get',
    '/connections/{id}/repos',
    { params },
    { enabled: open, retry: false },
  )
  const create = api.useMutation('post', '/connections/{id}/webhooks', {
    // It may have got its secret just now.
    onSuccess: () => refresh(),
  })
  if (!open) {
    return (
      <Button look="plain" className="self-start" onClick={() => setOpen(true)}>
        Create the webhook for me
      </Button>
    )
  }
  const made = create.data && 'created' in create.data ? create.data : undefined
  return (
    <div className="flex flex-col gap-3">
      <Load query={repos}>
        {({ items }) =>
          items.length === 0 ? (
            <p className="text-muted">This access sees no repository.</p>
          ) : (
            <>
              <Select
                label="Repository"
                hint="The access token must be allowed to change its settings."
                value={repo}
                onChange={(event) => {
                  setRepo(event.target.value)
                  create.reset()
                }}
              >
                <option value="">Choose a repository</option>
                {items.map(({ name }) => (
                  <option key={name}>{name}</option>
                ))}
              </Select>
              <Button
                look="plain"
                className="self-start"
                disabled={!repo || create.isPending || made !== undefined}
                onClick={() => create.mutate({ params, body: { repo } })}
              >
                {create.isPending ? 'Creating…' : 'Create webhook'}
              </Button>
            </>
          )
        }
      </Load>
      <output className="empty:hidden">
        {made &&
          (made.created
            ? `The webhook of ${repo} is ready. A push can deploy now.`
            : 'The Git host has not answered yet. Look at the webhooks of the repository there in a minute.')}
      </output>
      <Problem error={create.error} />
      {create.error && (
        <p className="text-muted">
          To add it by hand, first save a secret of your own here. Podnest may have made one that
          nobody can read.
        </p>
      )}
    </div>
  )
}
