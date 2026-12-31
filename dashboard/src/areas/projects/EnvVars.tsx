import { useMutation } from '@tanstack/react-query'
import { Lock, Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { EnvVar, Project, ScopeType, Service } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { type Column, Table, Tools } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { useRefresh } from './data'
import { envLine, readEnvFile, type Var } from './env-file'
import { changeOf, isReplaced } from './scopes'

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

type Open = { what: 'add' } | { what: 'change' | 'delete'; item: EnvVar }

const columnsOf = (items: EnvVar[]): Column<EnvVar>[] => [
  {
    title: 'Name',
    cell: (item) => (
      <div className="md:min-w-40">
        <span className="font-mono break-all">{item.name}</span>
        <div className="font-normal md:hidden">
          <Value item={item} />
        </div>
      </div>
    ),
  },
  { title: 'Value', wideOnly: true, cell: (item) => <Value item={item} /> },
  {
    title: 'Who gets it',
    wideOnly: true,
    cell: (item) => (
      <>
        {SCOPES[item.scope_type]}
        {isReplaced(item, items) && (
          <p className="text-muted">Not used here, a closer one has the same name.</p>
        )}
      </>
    ),
  },
  {
    title: 'Used by',
    wideOnly: true,
    cell: ({ build_time }) => (
      <span className="whitespace-nowrap text-muted">
        {build_time ? 'Build and app' : 'Only the app'}
      </span>
    ),
  },
]

export default function EnvVars(props: Props) {
  const { app } = props
  const [open, setOpen] = useState<Open>()
  const [text, setText] = useState('')
  const can = useCan()
  const vars = api.useQuery('get', '/services/{id}/env-vars', { params: { path: { id: app.id } } })
  const scopes = (Object.keys(SCOPES) as ScopeType[]).filter((scope) =>
    can('env_vars.create', placeOf(scope, props)),
  )
  const close = () => setOpen(undefined)
  const buttons = (item: EnvVar) => {
    const place = placeOf(item.scope_type, props)
    return (
      <>
        {can('env_vars.update', place) && (
          <Button
            look="plain"
            aria-label={`Change ${item.name}`}
            onClick={() => setOpen({ what: 'change', item })}
          >
            Change
          </Button>
        )}
        {can('env_vars.delete', place) && (
          <Button
            look="danger-soft"
            aria-label={`Delete ${item.name}`}
            onClick={() => setOpen({ what: 'delete', item })}
          >
            Delete
          </Button>
        )}
      </>
    )
  }
  const wanted = text.trim().toLowerCase()
  return (
    <Section
      title="Env vars"
      about="The next deploy uses what you change here."
      actions={
        scopes.length > 0 && (
          <Button look="plain" onClick={() => setOpen({ what: 'add' })}>
            <Plus size={16} />
            Add env vars
          </Button>
        )
      }
    >
      <Load query={vars}>
        {({ items }) => (
          <>
            {items.length > 0 && <Tools label="Find an env var" text={text} find={setText} />}
            <Table
              label="Env vars"
              rows={items.filter(({ name }) => name.toLowerCase().includes(wanted))}
              id={({ id }) => id}
              empty={wanted ? 'No env var has this in its name.' : 'This app has no env vars yet.'}
              columns={columnsOf(items)}
              actions={buttons}
            />
          </>
        )}
      </Load>
      {open?.what === 'add' && <Add app={app} scopes={scopes} close={close} />}
      {open?.what === 'change' && <Change app={app} item={open.item} close={close} />}
      {open?.what === 'delete' && <Delete app={app} item={open.item} close={close} />}
    </Section>
  )
}

function Value({ item }: { item: EnvVar }) {
  if (!item.secret) {
    return <span className="font-mono break-all whitespace-pre-wrap">{item.value}</span>
  }
  return (
    <span className="flex items-center gap-2 whitespace-nowrap text-muted">
      <Lock size={14} />
      Saved, hidden
    </span>
  )
}

/** Some values are only for the app, and a build should not see them. */
const BuildTime = ({ on }: { on: boolean }) => (
  <Check
    name="build_time"
    label="The build sees it too"
    defaultChecked={on}
    hint="Switch it off for a value that only the running app needs."
  />
)

type Added = { vars: Var[]; secret: boolean; build_time: boolean; scope_type: ScopeType }
type AddProps = { app: Service; scopes: ScopeType[]; close: () => void }

function Add({ app, scopes, close }: AddProps) {
  const refresh = useRefresh()
  const [text, setText] = useState('')
  const [problem, setProblem] = useState<string>()
  const add = useMutation({
    mutationFn: async ({ vars, ...rest }: Added) => {
      const params = { path: { id: app.id } }
      const left = [...vars]
      let answer: unknown
      try {
        while (left[0]) {
          const body = { ...left[0], ...rest }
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
    <Window title="Add env vars" wide close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const read = readEnvFile(text)
          const empty = read.vars.length === 0 ? 'Write at least one NAME=value.' : undefined
          setProblem(read.problem ?? empty)
          if (read.problem ?? empty) return
          const scope_type = form.get('scope') as ScopeType
          add.mutate({
            vars: read.vars,
            secret: form.get('secret') === 'on',
            build_time: form.get('build_time') === 'on',
            scope_type,
          })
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
        <BuildTime on />
        <Problem error={problem ? new Error(problem) : add.error} />
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={add.isPending}>
            Add
          </Button>
        </div>
      </form>
    </Window>
  )
}

type OneProps = { app: Service; item: EnvVar; close: () => void }

function Change({ app, item, close }: OneProps) {
  const refresh = useRefresh()
  const save = api.useMutation('patch', '/services/{id}/env-vars/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${item.name} was changed.`, answer)
      await refresh()
      close()
    },
  })
  return (
    <Window title={`Change ${item.name}`} wide close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const body = changeOf(item, {
            value: String(form.get('value')),
            build_time: form.get('build_time') === 'on',
          })
          if (!body) return close()
          save.mutate({ params: { path: { id: app.id, item: item.id } }, body })
        }}
      >
        <TextArea
          label="New value"
          name="value"
          rows={3}
          ref={focus}
          defaultValue={item.value ?? ''}
          hint={item.secret && 'Leave it empty to keep the saved one.'}
          error={save.error}
        />
        <BuildTime on={item.build_time} />
        <Problem error={save.error} fields={['value']} />
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={save.isPending}>
            Save
          </Button>
        </div>
      </form>
    </Window>
  )
}

function Delete({ app, item, close }: OneProps) {
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/services/{id}/env-vars/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${item.name} was deleted.`, answer)
      await refresh()
      close()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Delete ${item.name}?`}
      action="Delete env var"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: app.id, item: item.id } } })}
      close={close}
    >
      <p>
        Who gets it now: {SCOPES[item.scope_type].toLowerCase()}. Running apps keep it until their
        next deploy.
      </p>
    </Confirm>
  )
}
