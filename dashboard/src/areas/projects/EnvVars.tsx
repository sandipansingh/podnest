import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { EnvVar, Project, ScopeType, Service } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { useRefresh } from './data'
import { envLine, readEnvFile, type Var } from './env-file'
import { isReplaced } from './scopes'

type Props = { app: Service; project: Project }

const SCOPES = {
  service: 'Only this app',
  environment: 'All apps in this environment',
  project: 'All apps in this project',
  team: 'All apps of the team',
} satisfies Record<ScopeType, string>

/** Whom an env var belongs to decides who may change it. */
function placeOf(scope: ScopeType, { app, project }: Props) {
  return {
    team_id: project.team_id,
    project_id: scope === 'team' ? undefined : project.id,
    environment_id: scope === 'team' || scope === 'project' ? undefined : app.environment_id,
  }
}

export default function EnvVars(props: Props) {
  const { app } = props
  const [adding, setAdding] = useState(false)
  const can = useCan()
  const vars = api.useQuery('get', '/services/{id}/env-vars', { params: { path: { id: app.id } } })
  const scopes = (Object.keys(SCOPES) as ScopeType[]).filter((scope) =>
    can('env_vars.create', placeOf(scope, props)),
  )
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-4">
        <p className="text-muted">The next deploy uses what you change here.</p>
        {scopes.length > 0 && !adding && (
          <Button onClick={() => setAdding(true)}>Add env vars</Button>
        )}
      </div>
      {adding && <Add app={app} scopes={scopes} close={() => setAdding(false)} />}
      <Load query={vars}>
        {({ items }) =>
          items.length === 0 ? (
            <Empty>This app has no env vars yet.</Empty>
          ) : (
            <Table items={items} {...props} />
          )
        }
      </Load>
    </>
  )
}

type AddProps = { app: Service; scopes: ScopeType[]; close: () => void }

function Add({ app, scopes, close }: AddProps) {
  const refresh = useRefresh()
  const [text, setText] = useState('')
  const [problem, setProblem] = useState<string>()
  const add = useMutation({
    mutationFn: async (all: { vars: Var[]; secret: boolean; scope_type: ScopeType }) => {
      const { vars, secret, scope_type } = all
      const params = { path: { id: app.id } }
      const left = [...vars]
      let answer: unknown
      try {
        while (left[0]) {
          const body = { ...left[0], secret, scope_type }
          answer = (await client.POST('/services/{id}/env-vars', { params, body })).data
          left.shift()
        }
      } catch (error) {
        // What worked is taken out, so that trying again does not meet it.
        if (left.length < vars.length) setText(left.map(envLine).join('\n'))
        throw error
      } finally {
        await refresh()
      }
      return answer
    },
    onSuccess: (answer, { vars }) => {
      // Each one is a change of its own, so only a single one can be taken back here.
      if (vars.length === 1) offerUndo(`${vars[0]!.name} was added.`, answer)
      close()
    },
  })
  return (
    <form
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        const read = readEnvFile(text)
        const empty = read.vars.length === 0 ? 'Write at least one NAME=value.' : undefined
        setProblem(read.problem ?? empty)
        if (read.problem ?? empty) return
        const scope_type = form.get('scope') as ScopeType
        add.mutate({ vars: read.vars, secret: form.get('secret') === 'on', scope_type })
      }}
    >
      <TextArea
        label="Env vars"
        value={text}
        onChange={(event) => setText(event.target.value)}
        placeholder="NAME=value"
        ref={focus}
        hint="One on each line, or the text of a .env file."
      />
      <Select label="Who gets them" name="scope">
        {scopes.map((scope) => (
          <option key={scope} value={scope}>
            {SCOPES[scope]}
          </option>
        ))}
      </Select>
      <Check
        name="secret"
        label="Secret"
        defaultChecked
        hint="Nobody can see the value again, only replace it."
      />
      <Problem error={problem ? new Error(problem) : add.error} />
      <div className="flex gap-2">
        <Button type="submit" disabled={add.isPending}>
          Add
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

function Table(props: Props & { items: EnvVar[] }) {
  return (
    <div className="overflow-x-auto rounded-md border border-line bg-panel">
      <table className="w-full text-left">
        <thead className="text-muted">
          <tr>
            {['Name', 'Value', 'Who gets it'].map((title) => (
              <th key={title} scope="col" className="px-4 py-2 font-normal">
                {title}
              </th>
            ))}
            <th scope="col">
              <span className="sr-only">Actions</span>
            </th>
          </tr>
        </thead>
        <tbody className="divide-y divide-line">
          {props.items.map((item) => (
            <Row key={item.id} item={item} {...props} />
          ))}
        </tbody>
      </table>
    </div>
  )
}

function Row({ item, items, ...props }: Props & { item: EnvVar; items: EnvVar[] }) {
  const [open, setOpen] = useState<'change' | 'delete'>()
  const can = useCan()
  const refresh = useRefresh()
  const place = placeOf(item.scope_type, props)
  const params = { path: { id: props.app.id, item: item.id } }
  const remove = api.useMutation('delete', '/services/{id}/env-vars/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${item.name} was deleted.`, answer)
      await refresh()
    },
  })
  return (
    <tr>
      <td className="px-4 py-2 font-mono break-all">{item.name}</td>
      <td className="px-4 py-2">
        {open === 'change' ? (
          <Change item={item} params={params} close={() => setOpen(undefined)} />
        ) : item.secret ? (
          <span className="text-muted">Saved, hidden</span>
        ) : (
          <span className="font-mono break-all whitespace-pre-wrap">{item.value}</span>
        )}
      </td>
      <td className="px-4 py-2">
        {SCOPES[item.scope_type]}
        {isReplaced(item, items) && (
          <p className="text-muted">Not used here, a closer one has the same name.</p>
        )}
      </td>
      <td className="px-4 py-2">
        <div className="flex justify-end gap-2">
          {can('env_vars.update', place) && open !== 'change' && (
            <Button
              look="plain"
              aria-label={`Change ${item.name}`}
              onClick={() => setOpen('change')}
            >
              Change
            </Button>
          )}
          {can('env_vars.delete', place) && (
            <Button
              look="plain"
              aria-label={`Delete ${item.name}`}
              onClick={() => setOpen('delete')}
            >
              Delete
            </Button>
          )}
        </div>
        {open === 'delete' && (
          <Confirm
            title={`Delete ${item.name}?`}
            action="Delete env var"
            pending={remove.isPending}
            error={remove.error}
            onConfirm={() => remove.mutate({ params })}
            close={() => {
              remove.reset()
              setOpen(undefined)
            }}
          >
            <p>
              Who gets it now: {SCOPES[item.scope_type].toLowerCase()}. Running apps keep it until
              their next deploy.
            </p>
          </Confirm>
        )}
      </td>
    </tr>
  )
}

type ChangeProps = {
  item: EnvVar
  params: { path: { id: string; item: string } }
  close: () => void
}

function Change({ item, params, close }: ChangeProps) {
  const refresh = useRefresh()
  const save = api.useMutation('patch', '/services/{id}/env-vars/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${item.name} was changed.`, answer)
      await refresh()
      close()
    },
  })
  return (
    <form
      className="flex min-w-60 flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        // As it is, because spaces and line breaks can belong to a value.
        const value = String(new FormData(event.currentTarget).get('value'))
        save.mutate({ params, body: { value } })
      }}
    >
      <TextArea
        label="New value"
        name="value"
        rows={2}
        ref={focus}
        defaultValue={item.value ?? ''}
        error={save.error}
      />
      <Problem error={save.error} fields={['value']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={save.isPending}>
          Save
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
