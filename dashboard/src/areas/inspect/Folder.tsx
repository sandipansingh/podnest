import { useQueryClient } from '@tanstack/react-query'
import { type ChangeEvent, useRef, useState } from 'react'
import { ApiError, api } from '../../api/client'
import type { Volume } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { clean } from '../logs/clean'
import { Editor } from './Editor'
import { contentUrl, type Entry, inside, size, steps } from './place'
import { LARGEST_FILE, toBase64 } from './text'

type Props = { serviceId: string; volume: Volume; mayChange: boolean; mayDelete: boolean }

const KINDS: Record<string, string> = { link: 'Link', other: 'Special file' }

export function Folder({ serviceId, volume, mayChange, mayDelete }: Props) {
  const [folder, setFolder] = useState('')
  const [open, setOpen] = useState<{ path: string; isNew: boolean }>()
  const [doomed, setDoomed] = useState<Entry>()
  const [upload, setUpload] = useState<File>()
  const [tooLarge, setTooLarge] = useState<string>()
  const input = useRef<HTMLInputElement>(null)
  const params = { path: { id: serviceId }, query: { volume_id: volume.id, path: folder } }
  const files = api.useQuery('get', '/services/{id}/files', { params })
  const queries = useQueryClient()
  const reload = () => queries.invalidateQueries({ queryKey: ['get', '/services/{id}/files'] })

  const remove = api.useMutation('delete', '/services/{id}/files', {
    onSuccess: () => setDoomed(undefined),
    // Also after a failure, because half of a folder may be gone.
    onSettled: reload,
  })
  const write = api.useMutation('post', '/services/{id}/files', {
    gcTime: 0,
    onSuccess: () => setUpload(undefined),
    onSettled: reload,
  })

  async function send(file: File) {
    const content_base64 = toBase64(new Uint8Array(await file.arrayBuffer()))
    const body = { volume_id: volume.id, path: inside(folder, file.name), content_base64 }
    write.mutate({ params: { path: { id: serviceId } }, body })
  }

  function choose(event: ChangeEvent<HTMLInputElement>, items: Entry[]) {
    const file = event.target.files?.[0]
    // So that the same file can be chosen again.
    event.target.value = ''
    if (!file) return
    write.reset()
    setTooLarge(undefined)
    if (file.size > LARGEST_FILE) setTooLarge(file.name)
    else if (items.some(({ name }) => name === file.name)) setUpload(file)
    else void send(file)
  }

  function go(path: string) {
    setFolder(path)
    write.reset()
    setTooLarge(undefined)
  }

  if (open) {
    const close = () => {
      setOpen(undefined)
      void reload()
    }
    return <Editor {...open} serviceId={serviceId} volumeId={volume.id} close={close} />
  }

  return (
    <section aria-label="Files" className="flex flex-col gap-3">
      <div className="flex min-h-9 flex-wrap items-center justify-between gap-3">
        <nav aria-label="Folder">
          <ol className="flex flex-wrap gap-x-2 font-mono">
            {[{ name: volume.mount_path, path: '' }, ...steps(folder)].map(({ name, path }) => (
              <li key={path} className="flex gap-2">
                <button
                  type="button"
                  aria-current={path === folder ? 'location' : undefined}
                  className="cursor-pointer text-left wrap-anywhere hover:underline"
                  onClick={() => go(path)}
                >
                  {clean(name)}
                </button>
                {path !== folder && <span aria-hidden="true">/</span>}
              </li>
            ))}
          </ol>
        </nav>
        {mayChange && files.data && (
          <div className="flex gap-2">
            <Button look="plain" onClick={() => setOpen({ path: folder, isNew: true })}>
              New file
            </Button>
            <Button disabled={write.isPending} onClick={() => input.current?.click()}>
              {write.isPending ? 'Uploading…' : 'Upload'}
            </Button>
            <input
              ref={input}
              type="file"
              hidden
              aria-label="File to upload"
              onChange={(event) => choose(event, files.data!.items)}
            />
          </div>
        )}
      </div>
      {tooLarge && (
        <Problem
          error={
            new ApiError('invalid', `${clean(tooLarge)} is larger than 5 MB, which is too much.`)
          }
        />
      )}
      {!upload && <Problem error={write.error} />}
      <Load query={files}>
        {({ items, complete }) =>
          items.length === 0 ? (
            <Empty>This folder is empty.</Empty>
          ) : (
            <>
              <ul className="divide-y divide-line rounded-md border border-line bg-panel contain-inline-size">
                {items.map((entry) => (
                  <Row
                    key={entry.name}
                    entry={entry}
                    url={contentUrl(serviceId, volume.id, inside(folder, entry.name))}
                    mayChange={mayChange}
                    enter={() => go(inside(folder, entry.name))}
                    edit={() => setOpen({ path: inside(folder, entry.name), isNew: false })}
                    remove={mayDelete ? () => setDoomed(entry) : undefined}
                  />
                ))}
              </ul>
              {!complete && (
                <p className="text-muted">This folder holds more files than can be shown.</p>
              )}
            </>
          )
        }
      </Load>
      {doomed && (
        <Confirm
          title={`Delete ${clean(doomed.name)}?`}
          action={doomed.kind === 'folder' ? 'Delete folder' : 'Delete file'}
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() =>
            remove.mutate({
              params: {
                path: { id: serviceId },
                query: { volume_id: volume.id, path: inside(folder, doomed.name) },
              },
            })
          }
          close={() => {
            setDoomed(undefined)
            remove.reset()
          }}
        >
          <p>
            {doomed.kind === 'folder' ? 'Everything in it is deleted too. ' : ''}
            This cannot be undone. Only a backup can bring it back.
          </p>
        </Confirm>
      )}
      {upload && (
        <Confirm
          title={`Replace ${clean(upload.name)}?`}
          action="Replace file"
          pending={write.isPending}
          error={write.error}
          onConfirm={() => void send(upload)}
          close={() => {
            setUpload(undefined)
            write.reset()
          }}
        >
          <p>There is already a file with this name. Its content cannot be brought back.</p>
        </Confirm>
      )}
    </section>
  )
}

type RowProps = {
  entry: Entry
  url: string
  mayChange: boolean
  enter: () => void
  edit: () => void
  remove?: () => void
}

function Row({ entry, url, mayChange, enter, edit, remove }: RowProps) {
  const name = clean(entry.name)
  const { kind } = entry
  return (
    <li className="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-2">
      {kind === 'folder' ? (
        <button
          type="button"
          className="cursor-pointer text-left font-mono wrap-anywhere underline"
          onClick={enter}
        >
          {name}/
        </button>
      ) : (
        <span className="font-mono wrap-anywhere">{name}</span>
      )}
      <span className="text-muted">
        {kind === 'file' ? size(entry.size_bytes) : KINDS[kind]}
        {kind === 'file' && ` · ${new Date(entry.changed_at).toLocaleString()}`}
      </span>
      <span className="ml-auto flex items-center gap-2">
        {kind === 'file' && mayChange && (
          <>
            <Button look="plain" aria-label={`Open ${name}`} onClick={edit}>
              Open
            </Button>
            <a
              href={url}
              download={entry.name}
              aria-label={`Download ${name}`}
              className="rounded-sm border border-line-strong px-3 py-1.5 font-medium"
            >
              Download
            </a>
          </>
        )}
        {remove && (
          <Button look="plain" aria-label={`Delete ${name}`} onClick={remove}>
            Delete
          </Button>
        )}
      </span>
    </li>
  )
}
