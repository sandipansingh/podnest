import { type SubmitEvent, useState } from 'react'
import { api } from '../../api/client'
import type { CiRunner, Connection } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { Window } from '../../ui/Window'
import { useRefresh } from '../projects/data'
import { useServers } from '../servers/data'
import { START, setupOf } from './setup'

type RunnerFormProps = {
  /** The runner to change, or none for a new one. */
  saved?: CiRunner
  /** Those to GitHub. */
  connections: Connection[]
  close: () => void
}

// The others say their own problem. Without its field, the one of the CPUs stands below the form.
const FIELDS = ['connection_id', 'repo', 'label', 'server_id', 'at_once', 'memory_mb']

export function RunnerForm({ saved, connections, close }: RunnerFormProps) {
  const start = { ...START, repo: '', ...saved }
  const [connection, setConnection] = useState(saved?.connection_id ?? connections[0]?.id ?? '')
  const servers = useServers()
  const repos = api.useQuery(
    'get',
    '/connections/{id}/repos',
    { params: { path: { id: connection } } },
    { enabled: connection !== '' },
  )
  const refresh = useRefresh()
  const done = (words: string) => async (answer: unknown) => {
    offerUndo(words, answer)
    close()
    await refresh()
  }
  const create = api.useMutation('post', '/ci-runners', {
    onSuccess: done('The runner was added.'),
  })
  const change = api.useMutation('put', '/ci-runners/{id}', {
    onSuccess: done('The runner was changed.'),
  })
  const error = saved ? change.error : create.error
  const send = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault()
    const body = {
      ...setupOf(new FormData(event.currentTarget), saved),
      connection_id: connection,
    }
    if (saved) change.mutate({ params: { path: { id: saved.id } }, body })
    else create.mutate({ body })
  }
  return (
    <Window title={saved ? `Change the runner for ${saved.repo}` : 'Add a runner'} close={close}>
      <form className="flex flex-col gap-5" onSubmit={send}>
        {connections.length > 1 && (
          <Select
            label="GitHub connection"
            name="connection_id"
            value={connection}
            onChange={(event) => setConnection(event.target.value)}
            error={error}
          >
            {connections.map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
        )}
        <Field
          ref={focus}
          label="Repository"
          name="repo"
          list="runner-repos"
          placeholder="acme/shop"
          defaultValue={start.repo}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          required
          hint="Everyone who can push to it can run their own programs on the server."
          error={error}
        />
        <datalist id="runner-repos">
          {repos.data?.items.map(({ name }) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
        </datalist>
        <Field
          label="Label"
          name="label"
          defaultValue={start.label}
          autoCapitalize="none"
          spellCheck={false}
          required
          hint="A job runs here if its runs-on has this."
          error={error}
        />
        {servers.data && servers.data.length > 1 && (
          <Select label="Server" name="server_id" defaultValue={start.server_id} error={error}>
            {servers.data.map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
        )}
        <div className="grid grid-cols-3 items-start gap-3 max-md:grid-cols-1">
          <Field
            label="Jobs at once"
            name="at_once"
            type="number"
            min={1}
            max={10}
            defaultValue={start.at_once}
            required
            error={error}
          />
          <Field
            label="Memory, MB"
            name="memory_mb"
            type="number"
            min={512}
            defaultValue={start.memory_mb}
            required
            hint="For each job"
            error={error}
          />
          <Field
            label="CPUs"
            name="cpu"
            type="number"
            min={0.1}
            step={0.1}
            defaultValue={start.cpu_milli / 1000}
            required
            hint="For each job"
          />
        </div>
        <Problem error={error} fields={FIELDS} />
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={create.isPending || change.isPending}>
            {saved ? 'Save' : 'Add runner'}
          </Button>
        </div>
      </form>
    </Window>
  )
}
