import { Lock, Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, TextArea } from '../../ui/fields'
import { Table } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { useRefresh } from '../projects/data'
import { readEnvFile } from '../projects/env-file'
import { type PreviewVar, thingOf, varsWith, varsWithout } from './preview'

type Props = { app: Service; project: Project }

/** Env vars that only the previews of an app get, such as its address in `APP_URL`. */
export function PreviewVars({ app, project }: Props) {
  const can = useCan()
  const may = (right: string) =>
    can(`env_vars.${right}`, {
      team_id: project.team_id,
      project_id: project.id,
      environment_id: app.environment_id,
    })
  const [adding, setAdding] = useState(false)
  const [removing, setRemoving] = useState<PreviewVar>()
  const here = { params: { path: { id: app.id } } }
  const vars = api.useQuery(
    'get',
    '/services/{id}/previews/env-vars',
    here,
    // Whoever may not read them gets an error that says nothing useful.
    { enabled: may('read') },
  )
  if (!may('read')) return null
  return (
    <Section
      title="Env vars only for previews"
      about={`They go before those of the ${thingOf(app)}. An open preview gets them with its next push. Pull requests from other repositories never get them.`}
      actions={
        may('create') &&
        may('update') && (
          <Button look="plain" onClick={() => setAdding(true)} disabled={!vars.data}>
            <Plus size={16} />
            Add for previews
          </Button>
        )
      }
    >
      <Load query={vars}>
        {({ items }) => (
          <>
            <Table
              label="Env vars only for previews"
              rows={items}
              id={({ name }) => name}
              empty={`Previews get the env vars of the ${thingOf(app)} as they are.`}
              columns={[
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
              ]}
              actions={(item) =>
                may('delete') &&
                may('update') && (
                  <Button
                    look="danger-soft"
                    aria-label={`Delete ${item.name} for previews`}
                    onClick={() => setRemoving(item)}
                  >
                    Delete
                  </Button>
                )
              }
            />
            {adding && <Add app={app} items={items} close={() => setAdding(false)} />}
            {removing && (
              <Remove
                app={app}
                items={items}
                item={removing}
                close={() => setRemoving(undefined)}
              />
            )}
          </>
        )}
      </Load>
    </Section>
  )
}

function Value({ item }: { item: PreviewVar }) {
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

/** Saves the whole list, because that is one change that one click takes back. */
function useSave(done: string, close: () => void) {
  const refresh = useRefresh()
  return api.useMutation('put', '/services/{id}/previews/env-vars', {
    onSuccess: async (answer) => {
      offerUndo(done, answer)
      await refresh()
      close()
    },
  })
}

type ListProps = { app: Service; items: PreviewVar[]; close: () => void }

function Add({ app, items, close }: ListProps) {
  const [problem, setProblem] = useState<string>()
  const save = useSave(`Env vars for previews of ${app.name} were saved.`, close)
  return (
    <Window title="Add env vars for previews" wide close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const read = readEnvFile(String(form.get('vars')))
          const empty = read.vars.length === 0 ? 'Write at least one NAME=value.' : undefined
          setProblem(read.problem ?? empty)
          if (read.problem ?? empty) return
          const secret = form.get('secret') === 'on'
          const build_time = form.get('build_time') === 'on'
          const added = read.vars.map((one) => ({ ...one, secret, build_time }))
          save.mutate({
            params: { path: { id: app.id } },
            body: { items: varsWith(items, added) },
          })
        }}
      >
        <TextArea
          label="Env vars"
          name="vars"
          ref={focus}
          placeholder={'APP_URL=${PODNEST_URL}'}
          hint="One on each line, or the text of a .env file. A name that is already in this list gets the new value."
        />
        <p className="text-muted">
          <code className="font-mono">{'${PODNEST_URL}'}</code> becomes the address of each preview,
          with https://. <code className="font-mono">{'${PODNEST_PULL_REQUEST}'}</code> becomes the
          number of its pull request.
        </p>
        <Check
          name="secret"
          label="Secret"
          hint="Nobody can see the value again, only replace it."
        />
        <Check
          name="build_time"
          label="The build sees it too"
          defaultChecked
          hint="Switch it off for a value that is only needed while it runs."
        />
        <Problem error={problem ? new Error(problem) : save.error} />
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

function Remove({ app, items, item, close }: ListProps & { item: PreviewVar }) {
  const save = useSave(`${item.name} for previews was deleted.`, close)
  return (
    <Confirm
      look="danger"
      title={`Delete ${item.name} for previews?`}
      action="Delete env var"
      pending={save.isPending}
      error={save.error}
      onConfirm={() =>
        save.mutate({
          params: { path: { id: app.id } },
          body: { items: varsWithout(items, item.name) },
        })
      }
      close={close}
    >
      <p>
        If the {thingOf(app)} has an env var with this name, its previews get that value with their
        next push.
      </p>
    </Confirm>
  )
}
