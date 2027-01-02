import { FileArchive, FolderUp, FolderCheck, LoaderCircle } from 'lucide-react'
import { type ComponentProps, useEffect, useEffectEvent, useRef, useState } from 'react'
import { Button, Problem } from '../../ui'
import { ofDrop, ofField } from './dropped'
import { choose, type Chosen, mayMissHidden, type Picked, withoutTop } from './pack'
import { unzip } from './zip'

/** Files that are ready to be sent. */
export type Ready = Chosen & {
  name: string
  /** The browser may have left out the files whose names begin with a dot. */
  noHidden: boolean
}

async function prepare(all: Picked[]): Promise<Ready> {
  const zip = all.length === 1 && /\.zip$/i.test(all[0]!.path) ? all[0]!.file : undefined
  const { name, files } = withoutTop(zip ? await unzip(zip) : all)
  const chosen = await choose(files)
  if (chosen.files.length === 0) throw new Error('There are no files to deploy in it.')
  const alone = chosen.files.length === 1 ? chosen.files[0]!.path : 'Your files'
  return { name: zip?.name ?? name ?? alone, noHidden: !zip && mayMissHidden(all), ...chosen }
}

const sizeOf = (files: Picked[]) => {
  const bytes = files.reduce((sum, { file }) => sum + file.size, 0)
  return bytes < 1e6 ? `${Math.ceil(bytes / 1e3)} KB` : `${(bytes / 1e6).toFixed(1)} MB`
}

/** The first names, so that a long list stays one line. */
const some = (names: string[]) =>
  names.slice(0, 3).join(', ') + (names.length > 3 ? ` and ${names.length - 3} more` : '')

type Props = {
  ready: Ready | undefined
  change: (ready: Ready | undefined) => void
  /** How much was sent, from 0 to 1, while it is sent. */
  part?: number | undefined
}

/** Takes a folder, files or a zip from this computer, by drop or by choice. */
export function DropFiles({ ready, change, part }: Props) {
  const [over, setOver] = useState(false)
  const [reading, setReading] = useState(false)
  const [problem, setProblem] = useState<unknown>()
  const folder = useRef<HTMLInputElement>(null)
  const single = useRef<HTMLInputElement>(null)

  const take = async (all: Picked[] | Promise<Picked[]>) => {
    setReading(true)
    setProblem(undefined)
    try {
      change(await prepare(await all))
    } catch (error) {
      change(undefined)
      setProblem(error)
    } finally {
      setReading(false)
    }
  }
  const field = {
    type: 'file',
    multiple: true,
    hidden: true,
    onChange: ({ currentTarget }) => {
      const files = ofField(currentTarget.files!)
      // So that the same folder can be chosen again.
      currentTarget.value = ''
      if (files.length > 0) void take(files)
    },
  } satisfies ComponentProps<'input'>
  const sending = part !== undefined
  const busy = sending || reading

  // On the whole page, because the browser would open a file that lands beside the box.
  const drop = useEffectEvent((event: DragEvent) => {
    if (!event.dataTransfer?.types.includes('Files')) return
    event.preventDefault()
    setOver(event.type === 'dragover' && !busy)
    if (event.type === 'drop' && !busy) void take(ofDrop(event.dataTransfer))
  })
  const leave = useEffectEvent((event: DragEvent) => {
    if (!event.relatedTarget) setOver(false)
  })
  useEffect(() => {
    const stop = new AbortController()
    const { signal } = stop
    window.addEventListener('dragover', drop, { signal })
    window.addEventListener('drop', drop, { signal })
    window.addEventListener('dragleave', leave, { signal })
    return () => stop.abort()
  }, [])
  useEffect(() => {
    if (!sending) return
    // Closing the page would end the upload.
    const ask = (event: Event) => event.preventDefault()
    window.addEventListener('beforeunload', ask)
    return () => window.removeEventListener('beforeunload', ask)
  }, [sending])
  const Sign = reading ? LoaderCircle : ready ? FolderCheck : over ? FileArchive : FolderUp

  return (
    <div className="flex flex-col gap-3">
      <div
        className={`relative overflow-hidden rounded-lg border p-6 transition-colors max-md:p-4 ${over ? 'border-text bg-selected' : ready ? 'border-line bg-raised' : 'border-dashed border-line-strong bg-raised'}`}
      >
        <div className="flex flex-wrap items-center gap-x-4 gap-y-3">
          <span
            key={ready ? 'ready' : 'empty'}
            className={`grid size-10 shrink-0 place-items-center rounded-md border border-line-strong/60 bg-selected ${ready ? 'text-live motion-safe:animate-pop' : 'text-muted'}`}
          >
            <Sign size={18} className={reading ? 'motion-safe:animate-spin' : ''} />
          </span>
          <div className="min-w-0 flex-1 basis-52">
            <p className="font-medium wrap-anywhere" aria-live="polite">
              {reading
                ? 'Reading the files…'
                : over
                  ? 'Let go to choose this'
                  : (ready?.name ?? 'Drop a folder, a zip or files here')}
            </p>
            <p className="text-muted">
              {sending
                ? part < 1
                  ? `Sending, ${Math.floor(part * 100)}%`
                  : 'Starting the deploy…'
                : ready
                  ? `${ready.files.length} ${ready.files.length === 1 ? 'file' : 'files'}, ${sizeOf(ready.files)}`
                  : 'Choose the folder that holds your .gitignore, and what it names stays here. Up to 500 MB.'}
            </p>
          </div>
          <div className="flex flex-wrap gap-2">
            <Button look="plain" disabled={busy} onClick={() => folder.current?.click()}>
              Choose a folder
            </Button>
            <Button look="quiet" disabled={busy} onClick={() => single.current?.click()}>
              Choose files
            </Button>
          </div>
        </div>
        {sending && (
          <div aria-hidden="true" className="absolute inset-x-0 bottom-0 h-0.5 bg-line">
            <div
              className="h-full bg-building transition-[width] duration-200"
              style={{ width: `${part * 100}%` }}
            />
          </div>
        )}
        <input {...field} ref={folder} aria-label="Folder to deploy" webkitdirectory="" />
        <input {...field} ref={single} aria-label="Files or zip to deploy" />
      </div>
      {ready && ready.secrets.length > 0 && (
        <p className="text-muted wrap-anywhere">
          {some(ready.secrets)} {ready.secrets.length > 1 ? 'stay' : 'stays'} on this computer. Add
          what the app needs under Env vars.
        </p>
      )}
      {ready && ready.noted.length > 0 && (
        <p className="text-muted wrap-anywhere">
          {some(ready.noted)} {ready.noted.length > 1 ? 'are' : 'is'} sent with the other files. Do
          not send passwords this way: Env vars keep them secret.
        </p>
      )}
      {ready?.noHidden && (
        <p role="note" className="text-muted">
          Safari leaves out files whose names begin with a dot. So everything that your .gitignore
          names is sent too, also passwords. To keep it here, choose a zip of the folder, or use
          Chrome or Firefox.
        </p>
      )}
      <Problem error={problem} />
    </div>
  )
}
