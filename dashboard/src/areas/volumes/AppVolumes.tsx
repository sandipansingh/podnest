import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service, Volume, VolumeKind } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { More, moreLook } from '../projects/More'
import { ConfigFile, ConfigText } from './ConfigFile'
import { ServerFolder, useMayAddFolder } from './ServerFolder'

const choice = `${moreLook} cursor-pointer text-left`

const ACTIONS = {
  volume: 'Delete volume',
  file: 'Delete config file',
  folder: 'Remove folder',
  database: 'Delete volume',
} satisfies Record<VolumeKind, string>

/** What happens to the files afterwards. */
const STAYS = {
  volume: 'The volume stays in the bin for 7 days. Then its files are deleted for good.',
  file: 'It stays in the bin for 7 days. Then it is deleted for good.',
  folder: 'The files stay on the server.',
  database: 'They stay in the database.',
} satisfies Record<VolumeKind, string>

type Props = { app: Service; project: Project }

const placeOf = ({ app, project }: Props) => ({
  team_id: project.team_id,
  project_id: project.id,
  environment_id: app.environment_id,
})

/** The folders of an app that stay when it is deployed again. */
export default function AppVolumes(props: Props) {
  const [adding, setAdding] = useState<'volume' | 'file' | 'folder'>()
  // Until then the running app does not know about a change.
  const [changed, setChanged] = useState(false)
  const can = useCan()
  const params = { path: { id: props.app.id } }
  const volumes = api.useQuery('get', '/services/{id}/volumes', { params })
  const mayAdd = can('volumes.create', placeOf(props))
  const mayAddFolder = useMayAddFolder()
  const close = () => setAdding(undefined)
  const done = () => setChanged(true)
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-4">
        <p className="max-w-prose text-muted">
          Every deploy starts with fresh files. A volume is a folder that stays, for example for
          uploads. A config file is a small text that you write here and the app reads. The files in
          volumes are in no backup until you{' '}
          <Link
            to="/projects/$projectId/apps/$serviceId/$tab"
            params={{ projectId: props.project.id, serviceId: props.app.id, tab: 'backups' }}
            className="underline"
          >
            set up backups
          </Link>
          . The app is offline while they are copied.
        </p>
        {mayAdd && !adding && (
          <div className="flex gap-2">
            <More>
              <button type="button" className={choice} onClick={() => setAdding('file')}>
                Add config file
              </button>
              {mayAddFolder && (
                <button type="button" className={choice} onClick={() => setAdding('folder')}>
                  Add folder of the server
                </button>
              )}
            </More>
            <Button onClick={() => setAdding('volume')}>Add volume</Button>
          </div>
        )}
      </div>
      {changed && props.app.live_deploy_id && (
        <Restart {...props} close={() => setChanged(false)} />
      )}
      {adding === 'volume' && <Form {...props} done={done} close={close} />}
      {adding === 'file' && <ConfigFile app={props.app} done={done} close={close} />}
      {adding === 'folder' && <ServerFolder app={props.app} done={done} close={close} />}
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
  const [open, setOpen] = useState<'change' | 'text' | 'delete'>()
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
  if (open === 'text') {
    return (
      <li className="p-4">
        <ConfigText app={props.app} item={item} done={done} close={close} />
      </li>
    )
  }
  return (
    <li className="flex flex-wrap items-center justify-between gap-4 px-4 py-3">
      <div className="min-w-0">
        <p className="wrap-anywhere">{item.name}</p>
        <p className="font-mono wrap-anywhere text-muted">{item.mount_path}</p>
        {item.kind === 'file' && <p className="text-muted">Config file, the app only reads it</p>}
        {item.owner && (
          <p className="text-muted">
            Files belong to <span className="font-mono">{item.owner}</span>
          </p>
        )}
        {item.server_path && (
          <p className="wrap-anywhere text-muted">
            Folder <span className="font-mono">{item.server_path}</span> of the server
            {item.read_only ? ', the app only reads it' : ', the app can change it'}
          </p>
        )}
      </div>
      <div className="flex gap-2">
        {item.kind === 'file' && can('volumes.update', place) && (
          <Button
            look="plain"
            aria-label={`Edit the text of ${item.name}`}
            onClick={() => setOpen('text')}
          >
            Edit text
          </Button>
        )}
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
          action={ACTIONS[item.kind]}
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: props.app.id, item: item.id } } })}
          close={() => {
            remove.reset()
            close()
          }}
        >
          <p>
            After its next deploy or restart, the app does not see{' '}
            {item.kind === 'file' ? 'this file' : 'these files'} any more. {STAYS[item.kind]}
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
    onSuccess: finish(`${item?.name} was changed.`),
  })
  const error = item ? change.error : create.error
  const isFile = item?.kind === 'file'
  const hasOwner = !item || item.kind === 'volume'
  return (
    <form
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        const body = {
          name: String(form.get('name')),
          mount_path: String(form.get('mount_path')),
          owner: hasOwner ? String(form.get('owner')) : null,
        }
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
        label={isFile ? 'File in the app' : 'Folder in the app'}
        name="mount_path"
        defaultValue={item?.mount_path}
        placeholder="/app/uploads"
        hint={
          isFile
            ? 'The whole path of the file.'
            : 'The whole path of the folder whose files have to stay.'
        }
        error={error}
        required
      />
      {hasOwner && (
        <Field
          label="Owner of the files (optional)"
          name="owner"
          defaultValue={item?.owner ?? ''}
          placeholder="1000:1000"
          hint="The numbers of the user and the group. Fill it in if the app does not run as root and gets “permission denied” here."
          error={error}
        />
      )}
      <Problem error={error} fields={['name', 'mount_path', 'owner']} />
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
