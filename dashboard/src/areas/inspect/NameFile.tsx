import { useState } from 'react'
import { api } from '../../api/client'
import { Button, Field, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { Window } from '../../ui/Window'
import { clean } from '../logs/clean'
import { inside } from './place'

type Props = {
  serviceId: string
  volumeId: string
  folder: string
  /** What gets another name. Without it, a new folder is made. */
  old?: string
  reload: () => void
  close: () => void
}

/** Asks for the name of a new folder, or for another name of what is there. */
export function NameFile({ serviceId, volumeId, folder, old, reload, close }: Props) {
  const [name, setName] = useState(old ?? '')
  const params = { path: { id: serviceId } }
  const finish = () => {
    reload()
    close()
  }
  const make = api.useMutation('post', '/services/{id}/files/folder', { onSuccess: finish })
  const rename = api.useMutation('post', '/services/{id}/files/rename', {
    onSuccess: (answer) => {
      offerUndo(`${clean(old ?? '')} has a new name.`, answer)
      finish()
    },
  })
  const { error, isPending } = old === undefined ? make : rename
  return (
    <Window title={old === undefined ? 'New folder' : `Rename ${clean(old)}`} close={close}>
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          if (old === undefined) {
            make.mutate({ params, body: { volume_id: volumeId, path: inside(folder, name) } })
          } else {
            const path = inside(folder, old)
            rename.mutate({ params, body: { volume_id: volumeId, path, name } })
          }
        }}
      >
        <Field
          label="Name"
          name="name"
          autoCapitalize="none"
          value={name}
          onChange={(event) => setName(event.target.value)}
          error={error}
          required
          ref={focus}
        />
        {old !== undefined && (
          <p className="text-muted">
            An app that looks for the old name does not find it any more.
          </p>
        )}
        <Problem error={error} fields={['name']} />
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={isPending || name === (old ?? '')}>
            {old === undefined ? 'Create folder' : 'Rename'}
          </Button>
        </div>
      </form>
    </Window>
  )
}
