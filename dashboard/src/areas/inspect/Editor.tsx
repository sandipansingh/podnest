import { useQuery } from '@tanstack/react-query'
import { ArrowLeft, FileText } from 'lucide-react'
import { type FormEvent, type ReactNode, useState } from 'react'
import { ApiError, api, client } from '../../api/client'
import { Button, buttonLook, Field, Load, Problem } from '../../ui'
import { focus, TextArea } from '../../ui/fields'
import { clean } from '../logs/clean'
import { contentUrl, inside } from './place'
import { LARGEST_TEXT, readText, type Text, toBase64, writeText } from './text'

type Props = {
  serviceId: string
  volumeId: string
  /** The file, or the folder of a new one. */
  path: string
  isNew: boolean
  close: () => void
}

export function Editor(props: Props) {
  return (
    <section aria-label="File" className="flex flex-col items-start gap-4">
      <Button look="quiet" className="-ml-3" onClick={props.close}>
        <ArrowLeft size={16} />
        All files
      </Button>
      {props.isNew ? (
        <Box title="New file">
          <Form {...props} content={{ text: '', lineEnd: '\n' }} />
        </Box>
      ) : (
        <Existing {...props} />
      )}
    </section>
  )
}

function Box({ title, children }: { title: ReactNode; children: ReactNode }) {
  return (
    <div className="w-full overflow-hidden rounded-lg border border-line bg-panel">
      <h2 className="flex min-h-12 items-center gap-3 border-b border-line bg-raised px-5 py-3 font-medium wrap-anywhere">
        <FileText size={16} className="shrink-0 text-muted" />
        {title}
      </h2>
      {children}
    </div>
  )
}

function Existing(props: Props) {
  const { serviceId, volumeId, path } = props
  const content = useQuery({
    queryKey: ['file', serviceId, volumeId, path],
    queryFn: async () => {
      const { data } = await client.GET('/services/{id}/files/content', {
        params: { path: { id: serviceId }, query: { volume_id: volumeId, path } },
        parseAs: 'arrayBuffer',
      })
      const bytes = new Uint8Array(data as unknown as ArrayBuffer)
      const text = bytes.length <= LARGEST_TEXT ? readText(bytes) : undefined
      return { text }
    },
    // It may hold passwords, and each look at it is in the history.
    gcTime: 0,
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    retry: false,
  })
  return (
    <Box title={<span className="font-mono">{clean(path)}</span>}>
      <Load query={content}>
        {({ text }) =>
          text ? (
            <Form {...props} content={text} />
          ) : (
            <div className="flex flex-col items-start gap-4 p-5">
              <p>This file cannot be changed here, because it is large or not a plain text.</p>
              <a
                href={contentUrl(serviceId, volumeId, path)}
                download
                className={buttonLook('plain')}
              >
                Download it
              </a>
            </div>
          )
        }
      </Load>
    </Box>
  )
}

function Form({ serviceId, volumeId, path, isNew, close, content }: Props & { content: Text }) {
  const [name, setName] = useState('')
  const [text, setText] = useState(content.text)
  const [slow, setSlow] = useState(false)
  const save = api.useMutation('post', '/services/{id}/files', {
    gcTime: 0,
    onSuccess: (answer) => {
      if ('done' in answer && answer.done === false) setSlow(true)
      else close()
    },
  })

  const changed = text !== content.text || name !== ''

  function submit(event: FormEvent) {
    event.preventDefault()
    const content_base64 = toBase64(writeText({ ...content, text }))
    const body = { volume_id: volumeId, path: isNew ? inside(path, name) : path, content_base64 }
    save.mutate({ params: { path: { id: serviceId } }, body })
  }

  return (
    <form onSubmit={submit}>
      <div className="flex flex-col gap-4 p-5">
        {isNew && (
          <Field
            ref={focus}
            label="Name"
            name="path"
            required
            autoCapitalize="none"
            value={name}
            onChange={(event) => setName(event.target.value)}
            hint="A file with this name is replaced."
            error={save.error}
          />
        )}
        <TextArea
          label="Content"
          name="content_base64"
          rows={20}
          value={text}
          onChange={(event) => setText(event.target.value)}
          error={save.error}
        />
        <Problem
          error={save.error}
          fields={isNew ? ['path', 'content_base64'] : ['content_base64']}
        />
        {slow && (
          <Problem
            error={new ApiError('slow', 'This takes longer than usual. Look again in a moment.')}
          />
        )}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-line px-5 py-3">
        <p className="text-muted">The app may only see the change after a restart.</p>
        <div className="flex gap-2">
          <Button look="plain" onClick={close}>
            {slow ? 'Back' : 'Cancel'}
          </Button>
          <Button type="submit" look={changed ? 'main' : 'plain'} disabled={save.isPending}>
            {save.isPending ? 'Saving…' : 'Save'}
          </Button>
        </div>
      </div>
    </form>
  )
}
