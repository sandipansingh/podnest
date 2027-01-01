import { Database, KeyRound, Lock, Plug, Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Connection, EnvVar, Project, ScopeType, Service } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { type Column, Table, Tools } from '../../ui/Table'
import { AskBeforeLeaving } from '../../ui/unsaved'
import { Window } from '../../ui/Window'
import { canConnect, partName, useBeside } from '../databases/connecting'
import { ConnectWindow } from '../databases/ConnectWindow'
import { useRefresh } from './data'
import { EnvFileNotes } from './EnvFileNotes'
import { readEnvFile } from './env-file'
import { type Compared, comparePaste } from './env-paste'
import { nounOf } from './noun'
import { changeOf, isReplaced } from './scopes'
import { StoreFields, storeOf, useStores, WhereFrom } from './StoreFields'
import { MissingEnv } from './MissingEnv'

type Props = { app: Service; project: Project }

const SCOPES: ScopeType[] = ['service', 'environment', 'project', 'team']

/** Says "Compose project", because the projects of Podnest stand in the same list. */
const whoGets = (app: Service): Record<ScopeType, string> => ({
  service: app.kind === 'compose' ? 'Only this Compose project' : 'Only this app',
  environment: 'All apps in this environment',
  project: 'All apps in this project',
  team: 'All apps of the team',
})

/** Whom an env var belongs to decides who may change it. */
function placeOf(scope: ScopeType, { app, project }: Props) {
  return {
    team_id: project.team_id,
    project_id: scope === 'team' ? undefined : project.id,
    environment_id: scope === 'team' || scope === 'project' ? undefined : app.environment_id,
  }
}

type Open = { what: 'add' | 'connect' } | { what: 'change' | 'delete'; item: EnvVar }

type Sources = { stores: Connection[]; beside: Service[] }

const columnsOf = (app: Service, items: EnvVar[], sources: Sources): Column<EnvVar>[] => [
  {
    title: 'Name',
    cell: (item) => (
      <div className="md:min-w-40">
        <span className="font-mono break-all">{item.name}</span>
        <div className="font-normal md:hidden">
          <Value item={item} {...sources} />
        </div>
      </div>
    ),
  },
  { title: 'Value', wideOnly: true, cell: (item) => <Value item={item} {...sources} /> },
  {
    title: 'Who gets it',
    wideOnly: true,
    cell: (item) => (
      <>
        {whoGets(app)[item.scope_type]}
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
        {build_time ? 'Build and ' : 'Only the '}
        {app.kind === 'compose' ? 'services' : 'app'}
      </span>
    ),
  },
]

export default function EnvVars(props: Props) {
  const { app, project } = props
  const { stores } = useStores(project.team_id)
  const beside = useBeside(app)
  const [open, setOpen] = useState<Open>()
  const [text, setText] = useState('')
  const can = useCan()
  const vars = api.useQuery('get', '/services/{id}/env-vars', { params: { path: { id: app.id } } })
  const scopes = SCOPES.filter((scope) => can('env_vars.create', placeOf(scope, props)))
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
          <div className="flex flex-wrap gap-2">
            {canConnect(app) &&
              scopes.includes('service') &&
              can('databases.update', placeOf('service', props)) && (
                <Button look="plain" onClick={() => setOpen({ what: 'connect' })}>
                  <Plug size={16} />
                  Connect a database
                </Button>
              )}
            <Button look="plain" onClick={() => setOpen({ what: 'add' })}>
              <Plus size={16} />
              Add env vars
            </Button>
          </div>
        )
      }
    >
      {app.kind === 'app' && <MissingEnv app={app} mayAdd={scopes.includes('service')} />}
      <Load query={vars}>
        {({ items }) => (
          <>
            {items.length > 0 && <Tools label="Find an env var" text={text} find={setText} />}
            <Table
              label="Env vars"
              rows={items.filter(({ name }) => name.toLowerCase().includes(wanted))}
              id={({ id }) => id}
              empty={
                wanted
                  ? 'No env var has this in its name.'
                  : `This ${nounOf(app)} has no env vars yet.`
              }
              columns={columnsOf(app, items, { stores, beside: beside.data ?? [] })}
              actions={buttons}
            />
          </>
        )}
      </Load>
      <AskBeforeLeaving>
        {open?.what === 'add' && vars.data && (
          <Add app={app} project={project} items={vars.data.items} scopes={scopes} close={close} />
        )}
        {open?.what === 'connect' && <ConnectWindow from={app} close={close} />}
        {open?.what === 'change' && (
          <Change app={app} project={project} item={open.item} close={close} />
        )}
        {open?.what === 'delete' && <Delete app={app} item={open.item} close={close} />}
      </AskBeforeLeaving>
    </Section>
  )
}

function Value({ item, stores, beside }: { item: EnvVar } & Sources) {
  const { store, database } = item
  if (database) {
    // Its name is only there for people who may see it, and while it is not in the bin.
    const name = beside.find(({ id }) => id === database.database_id)?.name ?? 'a database'
    return (
      <span className="flex items-start gap-2 text-muted">
        <Database size={14} className="mt-1 shrink-0" />
        <span className="wrap-anywhere">
          From {name}: {partName(database.part).toLowerCase()}
        </span>
      </span>
    )
  }
  if (store) {
    // Its name is only there for people who may see the connections.
    const name = stores.find(({ id }) => id === store.connection_id)?.name ?? 'a secret store'
    return (
      <span className="flex items-start gap-2 text-muted">
        <KeyRound size={14} className="mt-1 shrink-0" />
        <span className="wrap-anywhere">
          From {name}: <span className="font-mono">{store.path}</span>
        </span>
      </span>
    )
  }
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

/** Some values are only for what runs, and a build should not see them. */
const BuildTime = ({ on }: { on: boolean }) => (
  <Check
    name="build_time"
    label="The build sees it too"
    defaultChecked={on}
    hint="Switch it off for a value that is only needed while it runs."
  />
)

type AddProps = Props & { items: EnvVar[]; scopes: ScopeType[]; close: () => void }

function Add({ app, project, items, scopes, close }: AddProps) {
  const refresh = useRefresh()
  const [text, setText] = useState('')
  const [scope, setScope] = useState(scopes[0]!)
  const [problem, setProblem] = useState<string>()
  const [fromStore, setFromStore] = useState(false)
  const { may, stores } = useStores(project.team_id)
  const params = { path: { id: app.id } }
  const done = async (said: string, answer: unknown) => {
    offerUndo(said, answer)
    await refresh()
    close()
  }
  const addOne = api.useMutation('post', '/services/{id}/env-vars', {
    onSuccess: (answer, { body }) => done(`${body.name} was added.`, answer),
  })
  const addMany = api.useMutation('post', '/services/{id}/env-vars/paste', {
    onSuccess: (answer, { body: { vars } }) =>
      done(
        vars.length === 1 ? `${vars[0]!.name} was saved.` : `${vars.length} env vars were saved.`,
        answer,
      ),
  })
  const add = fromStore ? addOne : addMany
  const found = comparePaste(
    readEnvFile(text).vars,
    items.filter(({ scope_type }) => scope_type === scope),
  )
  return (
    <Window title="Add env vars" wide close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const scope_type = scope
          const build_time = form.get('build_time') === 'on'
          if (fromStore) {
            const store = storeOf(form)
            const name = String(form.get('name')).trim()
            if (store) addOne.mutate({ params, body: { name, store, build_time, scope_type } })
            return
          }
          const read = readEnvFile(text)
          const vars = [...found.added, ...found.replaced]
          const empty =
            read.vars.length === 0
              ? 'Write at least one NAME=value.'
              : vars.length === 0
                ? 'There is nothing new in this text.'
                : undefined
          setProblem(read.problem ?? empty)
          if (read.problem ?? empty) return
          const secret = form.get('secret') === 'on'
          const replace = found.replaced.length > 0
          addMany.mutate({ params, body: { vars, replace, secret, build_time, scope_type } })
        }}
      >
        {may && (
          <WhereFrom
            store={fromStore}
            choose={(store) => {
              setFromStore(store)
              setProblem(undefined)
              addOne.reset()
              addMany.reset()
            }}
          />
        )}
        {fromStore ? (
          <>
            <Field
              label="Name"
              name="name"
              required
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              placeholder="DATABASE_URL"
              error={add.error}
            />
            <StoreFields team_id={project.team_id} error={add.error} />
          </>
        ) : (
          <div className="flex flex-col gap-2">
            <TextArea
              label="Env vars"
              value={text}
              onChange={(event) => setText(event.target.value)}
              placeholder="NAME=value"
              ref={focus}
              hint="One on each line, or the text of a .env file."
            />
            <EnvFileNotes text={text} />
            <PasteNotes {...found} />
          </div>
        )}
        <Select
          label="Who gets them"
          value={scope}
          onChange={(event) => setScope(event.target.value as ScopeType)}
        >
          {scopes.map((one) => (
            <option key={one} value={one}>
              {whoGets(app)[one]}
            </option>
          ))}
        </Select>
        {!fromStore && (
          <Check
            name="secret"
            label="Secret"
            defaultChecked
            hint="Nobody can see the value again, only replace it."
          />
        )}
        <BuildTime on />
        <Problem
          error={problem ? new Error(problem) : add.error}
          fields={fromStore ? ['name', 'connection_id', 'path'] : []}
        />
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={add.isPending || (fromStore && stores.length === 0)}>
            {!fromStore && found.replaced.length > 0
              ? found.added.length > 0
                ? 'Add and replace'
                : 'Replace'
              : 'Add'}
          </Button>
        </div>
      </form>
    </Window>
  )
}

/** Nothing to say while all of them are new. */
function PasteNotes({ added, replaced, same, kept }: Compared) {
  if (replaced.length + same.length + kept.length === 0) return null
  const names = (all: { name: string }[]) => all.map(({ name }) => name).join(', ')
  return (
    <div aria-live="polite" className="flex flex-col gap-1 wrap-anywhere text-muted">
      {added.length > 0 && <p>New: {names(added)}.</p>}
      {replaced.length > 0 && <p>Already there, and get this value: {names(replaced)}.</p>}
      {same.length > 0 && <p>Already there with this value: {names(same)}.</p>}
      {kept.length > 0 && (
        <p>Stay as they are, because their value comes from elsewhere: {names(kept)}.</p>
      )}
    </div>
  )
}

type OneProps = { app: Service; item: EnvVar; close: () => void }

function Change({ app, project, item, close }: OneProps & Props) {
  const [fromStore, setFromStore] = useState(Boolean(item.store))
  // It stays connected until somebody asks for a value of its own.
  const [connected, setConnected] = useState(Boolean(item.database))
  const { may } = useStores(project.team_id)
  const refresh = useRefresh()
  const save = api.useMutation('patch', '/services/{id}/env-vars/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${item.name} was changed.`, answer)
      await refresh()
      close()
    },
  })
  const can = useCan()
  const place = (scope: ScopeType) => placeOf(scope, { app, project })
  const mayShare =
    item.scope_type === 'service' &&
    !item.database &&
    can('env_vars.delete', place('service')) &&
    can('env_vars.create', place('project'))
  const share = api.useMutation('post', '/services/{id}/env-vars/{item}/share', {
    onSuccess: async (answer) => {
      offerUndo(`${item.name} is for all apps in this project now.`, answer)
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
          const build_time = form.get('build_time') === 'on'
          if (connected) {
            if (build_time === item.build_time) return close()
            save.mutate({ params: { path: { id: app.id, item: item.id } }, body: { build_time } })
            return
          }
          // Whoever may not see the stores can still change the rest.
          const store = fromStore ? (may ? storeOf(form) : item.store) : undefined
          if (fromStore && !store) return
          const from = store ? { store } : { value: String(form.get('value')) }
          const body = changeOf(item, { ...from, build_time })
          if (!body) return close()
          save.mutate({ params: { path: { id: app.id, item: item.id } }, body })
        }}
      >
        {connected && (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-line px-3 py-2">
            <p className="text-muted">Its value comes from a database.</p>
            <Button look="plain" onClick={() => setConnected(false)}>
              Use another value
            </Button>
          </div>
        )}
        {!connected && (may || item.store) && (
          <WhereFrom
            store={fromStore}
            choose={(store) => {
              setFromStore(store)
              save.reset()
            }}
          />
        )}
        {!connected && fromStore && may && (
          <StoreFields team_id={project.team_id} saved={item.store} error={save.error} />
        )}
        {!connected && !fromStore && (
          <TextArea
            label="New value"
            name="value"
            rows={3}
            ref={focus}
            required={Boolean(item.store ?? item.database)}
            defaultValue={item.value ?? ''}
            hint={
              item.secret &&
              !item.store &&
              !item.database &&
              'Leave it empty to keep the saved one.'
            }
            error={save.error}
          />
        )}
        {mayShare && (
          <div className="flex flex-col gap-2">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <p className="text-muted">{whoGets(app).service} gets it.</p>
              <Button
                look="plain"
                disabled={share.isPending}
                onClick={() => {
                  const params = { path: { id: app.id, item: item.id } }
                  share.mutate({ params, body: { scope_type: 'project' } })
                }}
              >
                Share with the project
              </Button>
            </div>
            <Problem error={share.error} />
          </div>
        )}
        <BuildTime on={item.build_time} />
        <Problem error={save.error} fields={fromStore ? ['connection_id', 'path'] : ['value']} />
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
        Who gets it now: {whoGets(app)[item.scope_type]}. What runs now keeps it until its next
        deploy.
      </p>
    </Confirm>
  )
}
