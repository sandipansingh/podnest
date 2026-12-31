import { api, client } from '../../api/client'
import type { NewConfigFile, Service, Volume } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus, TextArea } from '../../ui/fields'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'

type Props = { app: Service; done: () => void; close: () => void }

/** A small file that a person writes here and the app reads. */
export function ConfigFile({ app, done, close }: Props) {
  const refresh = useRefresh()
  const { ask, pending, error, question } = useAskFirst({
    title: 'Add this config file?',
    action: 'Add file',
    send: async (body: NewConfigFile, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.POST('/services/{id}/config-files', { params, body })).data
    },
    done: async (answer) => {
      offerUndo('The config file was added.', answer)
      done()
      close()
      await refresh()
    },
  })
  return (
    <>
      <form
        className="flex max-w-2xl flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          ask({
            name: String(form.get('name')),
            mount_path: String(form.get('mount_path')),
            content: textOf(form),
          })
        }}
      >
        <Field label="Name" name="name" error={error} required ref={focus} />
        <Field
          label="File in the app"
          name="mount_path"
          autoCapitalize="none"
          placeholder="/etc/nginx/nginx.conf"
          hint="The whole path of the file."
          error={error}
          required
        />
        <Text error={error} />
        <Problem error={error} fields={['name', 'mount_path', 'content']} />
        <Buttons action="Add config file" pending={pending} close={close} />
      </form>
      {question}
    </>
  )
}

/** The text of a config file that is there already. */
export function ConfigText({ app, item, done, close }: Props & { item: Volume }) {
  const params = { path: { id: app.id, item: item.id } }
  // It can hold passwords, so it is read each time and not kept.
  const file = api.useQuery(
    'get',
    '/services/{id}/config-files/{item}',
    { params },
    { gcTime: 0, staleTime: Infinity, refetchOnWindowFocus: false },
  )
  const refresh = useRefresh()
  const { ask, pending, error, question } = useAskFirst({
    title: `Replace the text of ${item.name}?`,
    action: 'Save text',
    send: async (content: string, plan) => {
      const { data } = await client.PUT('/services/{id}/config-files/{item}', {
        params: { ...params, query: { plan } },
        body: { content },
      })
      return data
    },
    done: async (answer) => {
      offerUndo(`${item.name} was changed.`, answer)
      done()
      close()
      await refresh()
    },
  })
  return (
    <Load query={file}>
      {({ content }) => (
        <>
          <form
            className="flex max-w-2xl flex-col gap-4"
            onSubmit={(event) => {
              event.preventDefault()
              const text = textOf(new FormData(event.currentTarget))
              if (text === content) close()
              else ask(text)
            }}
          >
            <Text label={`Text of ${item.name}`} saved={content} error={error} />
            <Problem error={error} fields={['content']} />
            <Buttons action="Save" pending={pending} close={close} />
          </form>
          {question}
        </>
      )}
    </Load>
  )
}

/** Forms send line ends of Windows, which many programs do not understand. */
const textOf = (form: FormData) => String(form.get('content')).replaceAll('\r\n', '\n')

const Text = (props: { label?: string; saved?: string; error: unknown }) => (
  <TextArea
    label={props.label ?? 'Text'}
    name="content"
    rows={12}
    defaultValue={props.saved}
    hint="At most 256 KB. It is saved encrypted, and only people who may change it can read it."
    error={props.error}
  />
)

const Buttons = (props: { action: string; pending: boolean; close: () => void }) => (
  <div className="flex gap-2">
    <Button type="submit" disabled={props.pending}>
      {props.action}
    </Button>
    <Button look="plain" onClick={props.close}>
      Cancel
    </Button>
  </div>
)
