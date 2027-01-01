import { useMutation } from '@tanstack/react-query'
import { useEffect, useRef, useState } from 'react'
import { ApiError, api } from '../../api/client'
import type { BackupStore } from '../../api/schema'
import { Field, Problem } from '../../ui'
import { Select } from '../../ui/fields'
import { FormWindow } from '../teams/parts'
import { only, type Source, storeFor, useDatabases, useRefresh } from './data'
import { fileHint, kindOf, LARGEST_FILE, sendFile } from './file'
import { StoreSelect } from './parts'

/** Makes a backup out of a file from somewhere else. The database changes only with its restore. */
export function LoadFile(props: { source: Source; stores: BackupStore[]; close: () => void }) {
  const { source, close } = props
  const refresh = useRefresh()
  const stores = props.stores.filter(({ team_id }) => team_id === source.team_id)
  const [storeId, setStoreId] = useState('')
  const store = storeFor(stores, storeId)
  // A project gets the file into one of its databases.
  const databases = useDatabases(source)
  const [chosen, setChosen] = useState('')
  const inside = databases.find(({ name }) => name === chosen) ?? databases[0]
  const isProject = source.kind !== 'database'
  const [part, setPart] = useState(0)
  const stop = useRef<AbortController>(undefined)
  // Whoever closes the window does not want the rest to arrive.
  useEffect(() => () => stop.current?.abort(), [])
  const query = { store_id: store?.id ?? '', plan: true, ...(inside && { part: inside.name }) }
  const params = { path: { id: source.id }, query }
  const plan = api.useQuery(
    'post',
    '/databases/{id}/backup-from-file',
    { params, body: '' },
    {
      enabled: store !== undefined && (!isProject || inside !== undefined),
      retry: false,
      gcTime: 0,
      staleTime: 0,
    },
  )
  const warnings = plan.data && 'change' in plan.data ? plan.data.change.warnings : []
  const send = useMutation({
    mutationFn: async ({ file, database }: { file: File; database: string | undefined }) => {
      if (!store) return
      if (file.size > LARGEST_FILE) {
        throw new ApiError('invalid', 'The file is larger than 5 GB.', 'file')
      }
      setPart(0)
      stop.current = new AbortController()
      const { signal } = stop.current
      await sendFile({
        serviceId: source.id,
        storeId: store.id,
        part: inside?.name,
        database,
        file,
        progress: setPart,
        signal,
      })
    },
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  const percent = Math.floor(part * 100)
  return (
    <FormWindow
      title={`Load a file for ${only(source, inside?.name).name}`}
      action="Send file"
      pending={send.isPending || warnings.length === 0}
      error={send.error}
      fields={['file', 'store_id', 'database']}
      send={(form) => {
        const file = form.get('file')
        const database = form.get('database')?.toString().trim() || undefined
        if (file instanceof File) send.mutate({ file, database })
      }}
      close={close}
    >
      {databases.length > 1 && (
        <Select
          label="Into which database"
          value={inside?.name}
          onChange={(event) => setChosen(event.target.value)}
        >
          {databases.map(({ name, engine }) => (
            <option key={name} value={name}>
              {name} ({engine})
            </option>
          ))}
        </Select>
      )}
      <Field
        label="File"
        name="file"
        type="file"
        className="w-full text-muted file:mr-3 file:h-9 file:cursor-pointer file:rounded-md file:border file:border-line-strong/70 file:bg-raised file:px-3 file:font-medium file:text-text"
        required
        disabled={send.isPending}
        hint={fileHint(inside ? kindOf(inside.engine) : source.engine)}
        error={send.error}
      />
      {isProject && (
        <Field
          label="Name inside the server"
          name="database"
          disabled={send.isPending}
          hint="Only if this server holds several databases. Empty means the only one."
          error={send.error}
        />
      )}
      <StoreSelect stores={stores} value={store?.id} error={send.error} choose={setStoreId} />
      <div aria-live="polite" className="flex flex-col gap-2 text-muted empty:hidden">
        <Problem error={plan.error} />
        {warnings.map((warning) => (
          <p key={warning}>{warning}</p>
        ))}
      </div>
      {send.isPending && (
        <div className="flex flex-col gap-2">
          <progress className="w-full accent-button" max={100} value={percent} aria-label="Sent" />
          <p className="text-muted">
            {percent < 100 ? `${percent}% sent. Closing this window stops it.` : 'Almost done…'}
          </p>
        </div>
      )}
    </FormWindow>
  )
}
