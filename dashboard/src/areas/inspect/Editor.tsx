import { useQuery } from '@tanstack/react-query'
import { type FormEvent, useState } from 'react'
import { ApiError, api, client } from '../../api/client'
import { Button, Empty, Field, Load, Problem } from '../../ui'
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
    <section aria-label="File" className="flex flex-col gap-4">
      {props.isNew ? (
        <Form {...props} content={{ text: '', lineEnd: '\n' }} />
      ) : (
        <Existing {...props} />
      )}
    </section>
  )
}

function Existing(props: Props) {
  const { serviceId, volumeId, path, close } = props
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
    <>
      <h2 className="font-mono font-medium wrap-anywhere">{clean(path)}</h2>
      <Load query={content}>
        {({ text }) =>
          text ? (
            <Form {...props} content={text} />
          ) : (
            <Empty>
              This file cannot be changed here, because it is large or not a plain text.{' '}
              <a href={contentUrl(serviceId, volumeId, path)} download className="underline">
                Download it
              </a>{' '}
              instead.
            </Empty>
          )
        }
      </Load>
      {!content.data?.text && (
        <Button look="plain" className="self-start" onClick={close}>
          Back
        </Button>
      )}
    </>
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

  function submit(event: FormEvent) {
    event.preventDefault()
    const content_base64 = toBase64(writeText({ ...content, text }))
    const body = { volume_id: volumeId, path: isNew ? inside(path, name) : path, content_base64 }
    save.mutate({ params: { path: { id: serviceId } }, body })
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={submit}>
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
      <div className="flex gap-2">
        <Button type="submit" disabled={save.isPending}>
          {save.isPending ? 'Saving…' : 'Save'}
        </Button>
        <Button look="plain" onClick={close}>
          {slow ? 'Back' : 'Cancel'}
        </Button>
      </div>
      <p className="text-muted">The app may only see the change after a restart.</p>
    </form>
  )
}
