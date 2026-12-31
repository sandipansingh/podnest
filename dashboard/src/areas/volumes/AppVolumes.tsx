import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service, Volume } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { useRefresh } from '../projects/data'

type Props = { app: Service; project: Project }

const placeOf = ({ app, project }: Props) => ({
  team_id: project.team_id,
  project_id: project.id,
  environment_id: app.environment_id,
})

/** The folders of an app that stay when it is deployed again. */
export default function AppVolumes(props: Props) {
  const [adding, setAdding] = useState(false)
  // Until then the running app does not know about a change.
  const [changed, setChanged] = useState(false)
  const can = useCan()
  const params = { path: { id: props.app.id } }
  const volumes = api.useQuery('get', '/services/{id}/volumes', { params })
  const mayAdd = can('volumes.create', placeOf(props))
  const done = () => setChanged(true)
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-4">
        <p className="max-w-prose text-muted">
          Every deploy starts with fresh files. A volume is a folder that stays, for example for
          uploads. Its files are in no backup until you{' '}
          <Link
            to="/projects/$projectId/apps/$serviceId/$tab"
            params={{ projectId: props.project.id, serviceId: props.app.id, tab: 'backups' }}
            className="underline"
          >
            set up backups
          </Link>
          . The app is offline while they are copied.
        </p>
        {mayAdd && !adding && <Button onClick={() => setAdding(true)}>Add volume</Button>}
      </div>
      {changed && props.app.live_deploy_id && (
        <Restart {...props} close={() => setChanged(false)} />
      )}
      {adding && <Form {...props} done={done} close={() => setAdding(false)} />}
      <Load query={volumes}>
        {({ items }) =>
          items.length === 0 ? (
            <Empty>This app has no volumes yet.</Empty>
          ) : (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((item) => (
                <Row key={item.id} item={item} {...props} done={done} />
              ))}
            </ul>
          )
        }
      </Load>
    </>
  )
}

function Restart({ close, ...props }: Props & { close: () => void }) {
  const can = useCan()
  const refresh = useRefresh()
  const restart = api.useMutation('post', '/services/{id}/restart', {
    onSuccess: async () => {
      close()
      await refresh()
    },
  })
  return (
    <Panel>
      <div className="flex flex-wrap items-center justify-between gap-4">
        <output>The app gets the change with its next deploy or restart.</output>
        {can('services.restart', placeOf(props)) && !props.app.stopped && (
          <Button
            look="warn-soft"
            disabled={restart.isPending}
            onClick={() => restart.mutate({ params: { path: { id: props.app.id } } })}
          >
            Restart now
          </Button>
        )}
      </div>
      <Problem error={restart.error} />
    </Panel>
  )
}

function Row({ item, done, ...props }: Props & { item: Volume; done: () => void }) {
  const [open, setOpen] = useState<'change' | 'delete'>()
  const can = useCan()
  const refresh = useRefresh()
  const place = placeOf(props)
  const close = () => setOpen(undefined)
  const remove = api.useMutation('delete', '/services/{id}/volumes/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${item.name} was deleted.`, answer)
      done()
      await refresh()
    },
  })
  if (open === 'change') {
    return (
      <li className="p-4">
        <Form {...props} item={item} done={done} close={close} />
      </li>
    )
  }
  return (
    <li className="flex flex-wrap items-center justify-between gap-4 px-4 py-3">
      <div className="min-w-0">
        <p className="wrap-anywhere">{item.name}</p>
        <p className="font-mono wrap-anywhere text-muted">{item.mount_path}</p>
      </div>
      <div className="flex gap-2">
        {can('volumes.update', place) && (
          <Button look="plain" aria-label={`Change ${item.name}`} onClick={() => setOpen('change')}>
            Change
          </Button>
        )}
        {can('volumes.delete', place) && (
          <Button
            look="danger-soft"
            aria-label={`Delete ${item.name}`}
            onClick={() => setOpen('delete')}
          >
            Delete
          </Button>
        )}
      </div>
      {open === 'delete' && (
        <Confirm
          look="danger"
          title={`Delete ${item.name}?`}
          action="Delete volume"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: props.app.id, item: item.id } } })}
          close={() => {
            remove.reset()
            close()
          }}
        >
          <p>
            After its next deploy or restart, the app does not see these files any more.{' '}
            {item.kind === 'database'
              ? 'They stay in the database.'
              : 'The volume stays in the bin for 7 days. Then its files are deleted for good.'}
          </p>
        </Confirm>
      )}
    </li>
  )
}

type FormProps = Props & { item?: Volume; done: () => void; close: () => void }

/** For a new volume, or for a change of one. */
function Form({ app, item, done, close }: FormProps) {
  const refresh = useRefresh()
  const finish = (what: string) => async (answer: unknown) => {
    offerUndo(what, answer)
    done()
    close()
    await refresh()
  }
  const create = api.useMutation('post', '/services/{id}/volumes', {
    onSuccess: finish('The volume was added.'),
  })
  const change = api.useMutation('patch', '/services/{id}/volumes/{item}', {
    onSuccess: finish('The volume was changed.'),
  })
  const error = item ? change.error : create.error
  return (
    <form
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        const body = { name: String(form.get('name')), mount_path: String(form.get('mount_path')) }
        if (item) change.mutate({ params: { path: { id: app.id, item: item.id } }, body })
        else create.mutate({ params: { path: { id: app.id } }, body })
      }}
    >
      <Field
        label="Name"
        name="name"
        defaultValue={item?.name}
        error={error}
        required
        ref={focus}
      />
      <Field
        label="Folder in the app"
        name="mount_path"
        defaultValue={item?.mount_path}
        placeholder="/app/uploads"
        hint="The whole path of the folder whose files have to stay."
        error={error}
        required
      />
      <Problem error={error} fields={['name', 'mount_path']} />
      {!item && (
        <p className="text-muted">
          What the running app saved in this folder until now is not kept. Save a copy first if you
          need it.
        </p>
      )}
      <div className="flex gap-2">
        <Button type="submit" disabled={create.isPending || change.isPending}>
          {item ? 'Save' : 'Add volume'}
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
