import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { NewServerFolder, Service } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, focus } from '../../ui/fields'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'

/** Only for the Owner of the first team, which is the only one that sees the settings of the install. */
export function useMayAddFolder() {
  const may = useCan()('servers.mount')
  const settings = api.useQuery('get', '/settings', {}, { enabled: may, retry: false })
  return may && settings.isSuccess
}

type Props = { app: Service; done: () => void; close: () => void }

/** A folder of the server itself, which the app then sees. */
export function ServerFolder({ app, done, close }: Props) {
  const refresh = useRefresh()
  const { ask, pending, error, question } = useAskFirst({
    title: 'Give the app this folder of the server?',
    action: 'Add folder',
    send: async (body: NewServerFolder, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.POST('/services/{id}/server-folders', { params, body })).data
    },
    done: async (answer) => {
      offerUndo('The folder was added.', answer)
      done()
      close()
      await refresh()
    },
  })
  return (
    <>
      <form
        className="flex max-w-lg flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          ask({
            name: String(form.get('name')),
            server_path: String(form.get('server_path')),
            mount_path: String(form.get('mount_path')),
            read_only: form.get('writes') !== 'on',
          })
        }}
      >
        <Field label="Name" name="name" error={error} required ref={focus} />
        <Field
          label="Folder on the server"
          name="server_path"
          autoCapitalize="none"
          placeholder="/mnt/films"
          hint="The whole path. It must be there already."
          error={error}
          required
        />
        <Field
          label="Folder in the app"
          name="mount_path"
          autoCapitalize="none"
          placeholder="/films"
          hint="Where the app sees it."
          error={error}
          required
        />
        <Check name="writes" label="The app can change the files" />
        <Problem error={error} fields={['name', 'server_path', 'mount_path']} />
        <div className="flex gap-2">
          <Button type="submit" disabled={pending}>
            Add folder
          </Button>
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
        </div>
      </form>
      {question}
    </>
  )
}
