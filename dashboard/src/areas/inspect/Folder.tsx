import { useQueryClient } from '@tanstack/react-query'
import {
  Download,
  File as FileIcon,
  FilePlus,
  Folder as FolderIcon,
  HardDrive,
  Link2,
  Trash2,
  Upload,
} from 'lucide-react'
import { type ChangeEvent, type ReactNode, useRef, useState } from 'react'
import { ApiError, api } from '../../api/client'
import type { Volume } from '../../api/schema'
import { Button, buttonLook, Load, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { useNow } from '../../ui/now'
import { type Column, Table, Tools } from '../../ui/Table'
import { ago } from '../deploys/words'
import { clean } from '../logs/clean'
import { Editor } from './Editor'
import { contentUrl, type Entry, inside, size, steps } from './place'
import { LARGEST_FILE, toBase64 } from './text'

type Props = {
  serviceId: string
  volume: Volume
  mayChange: boolean
  mayDelete: boolean
  /** The choice of the volume, next to the search. */
  children?: ReactNode
}

const KINDS: Record<string, string> = { link: 'Link', other: 'Special file' }

export function Folder({ serviceId, volume, mayChange, mayDelete, children }: Props) {
  const [folder, setFolder] = useState('')
  const [search, setSearch] = useState('')
  const now = useNow()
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
    setSearch('')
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

  const columns: Column<Entry>[] = [
    {
      title: 'Name',
      cell: (entry) => <Name entry={entry} open={opener(entry)} />,
    },
    {
      title: 'Size',
      right: true,
      cell: ({ kind, size_bytes }) => (
        <span className="whitespace-nowrap text-muted">
          {kind === 'file' ? size(size_bytes) : (KINDS[kind] ?? '')}
        </span>
      ),
    },
    {
      title: 'Changed',
      wideOnly: true,
      cell: ({ changed_at }) => (
        <span
          className="whitespace-nowrap text-muted"
          title={new Date(changed_at).toLocaleString()}
        >
          {ago(changed_at, now)}
        </span>
      ),
    },
  ]
  function opener(entry: Entry) {
    const path = inside(folder, entry.name)
    if (entry.kind === 'folder') return () => go(path)
    if (entry.kind === 'file' && mayChange) return () => setOpen({ path, isNew: false })
    return undefined
  }
  const wanted = search.trim().toLowerCase()
  const actions = (entry: Entry) => {
    const name = clean(entry.name)
    return (
      <>
        {entry.kind === 'file' && mayChange && (
          <a
            href={contentUrl(serviceId, volume.id, inside(folder, entry.name))}
            download={entry.name}
            aria-label={`Download ${name}`}
            title="Download"
            className={buttonLook('plain')}
          >
            <Download size={16} />
          </a>
        )}
        {mayDelete && (
          <Button
            look="danger-soft"
            aria-label={`Delete ${name}`}
            title="Delete"
            onClick={() => setDoomed(entry)}
          >
            <Trash2 size={16} />
          </Button>
        )}
      </>
    )
  }

  return (
    <section aria-label="Files" className="flex flex-col gap-4">
      <Tools label="Find in this folder" text={search} find={setSearch}>
        {children}
        {mayChange && files.data && (
          <div className="flex gap-2 md:ml-auto">
            <Button look="plain" onClick={() => setOpen({ path: folder, isNew: true })}>
              <FilePlus size={16} />
              New file
            </Button>
            <Button look="plain" disabled={write.isPending} onClick={() => input.current?.click()}>
              <Upload size={16} />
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
      </Tools>
      <nav aria-label="Folder" className="flex items-start gap-2">
        <HardDrive size={16} className="mt-0.5 text-muted" />
        <ol className="flex flex-wrap gap-x-2 font-mono">
          {[{ name: volume.mount_path, path: '' }, ...steps(folder)].map(({ name, path }) => (
            <li key={path} className="flex gap-2">
              <button
                type="button"
                aria-current={path === folder ? 'location' : undefined}
                className={`cursor-pointer text-left transition-colors wrap-anywhere ${path === folder ? '' : 'text-muted hover:text-text'}`}
                onClick={() => go(path)}
              >
                {clean(name)}
              </button>
              {path !== folder && (
                <span aria-hidden="true" className="text-muted">
                  /
                </span>
              )}
            </li>
          ))}
        </ol>
      </nav>
      {tooLarge && (
        <Problem
          error={
            new ApiError('invalid', `${clean(tooLarge)} is larger than 5 MB, which is too much.`)
          }
        />
      )}
      {!upload && <Problem error={write.error} />}
      <Load query={files}>
        {({ items, complete }) => (
          <>
            <Table
              label="Files"
              rows={items.filter(({ name }) => name.toLowerCase().includes(wanted))}
              id={({ name }) => name}
              columns={columns}
              actions={mayChange || mayDelete ? actions : undefined}
              empty={items.length === 0 ? 'This folder is empty.' : 'Nothing here has this name.'}
            />
            {!complete && (
              <p className="text-muted">This folder holds more files than can be shown.</p>
            )}
          </>
        )}
      </Load>
      {doomed && (
        <Confirm
          look="danger"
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
          look="danger"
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

const ICONS: Record<string, typeof FileIcon> = { folder: FolderIcon, link: Link2 }

function Name({ entry, open }: { entry: Entry; open?: () => void }) {
  const Icon = ICONS[entry.kind] ?? FileIcon
  const name = clean(entry.name)
  const folder = entry.kind === 'folder'
  return (
    <span className="flex items-start gap-3">
      <Icon size={16} className={`mt-0.5 shrink-0 ${folder ? '' : 'text-muted'}`} />
      {open ? (
        <button
          type="button"
          aria-label={folder ? undefined : `Open ${name}`}
          className="cursor-pointer text-left font-mono wrap-anywhere hover:underline"
          onClick={open}
        >
          {folder ? `${name}/` : name}
        </button>
      ) : (
        <span className="font-mono wrap-anywhere">{name}</span>
      )}
    </span>
  )
}
