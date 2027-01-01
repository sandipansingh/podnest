import type { ReactNode } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Field, Problem } from '../../ui'
import { Check, TextArea } from '../../ui/fields'
import { type ComposeSettings, type FileRow, hostOf, type PageRow } from './form'
import { CodeArea } from './CodeArea'

/** The names of the fields here, which show their own errors. */
export const SETTINGS = ['server_folders', 'memory_mb', 'timeout_seconds']

/** Those that this person sees, so that every other error is shown below the form. */
export function useShownSettings() {
  const mayMount = useCan()('servers.mount')
  return SETTINGS.filter((name) => mayMount || name !== 'server_folders')
}

/** The fields that belong together. */
export const Card = ({ children }: { children: ReactNode }) => (
  <div className="flex min-w-0 flex-col gap-5 rounded-lg border border-line bg-panel p-5 shadow-card">
    {children}
  </div>
)

type RowsProps<T> = { rows: T[]; change: (rows: T[]) => void }

/** The place of a row is its key: rows are only added at the end or taken out. */
function useRows<T>({ rows, change }: RowsProps<T>) {
  return {
    set: (at: number, some: Partial<T>) =>
      change(rows.map((row, n) => (n === at ? { ...row, ...some } : row))),
    remove: (at: number) => change(rows.filter((_, n) => n !== at)),
    add: (row: T) => change([...rows, row]),
  }
}

/** Which services are websites. `domains` are those of the project, once they are known. */
export function Pages({ domains, ...props }: RowsProps<PageRow> & { domains?: string[] }) {
  const { set, remove, add } = useRows(props)
  return (
    <fieldset className="flex flex-col items-start gap-3">
      <legend className="mb-1">Pages for visitors</legend>
      <p className="text-muted">
        Without one, Podnest takes the only service with an open port, if there is just one.
      </p>
      {props.rows.map((row, at) => (
        <fieldset key={at} aria-label={`Page ${at + 1}`} className="flex flex-col gap-2">
          <div className="grid gap-3 sm:grid-cols-2">
            <Field
              label="Service"
              required
              autoCapitalize="none"
              placeholder="web"
              value={row.service}
              onChange={(event) => set(at, { service: event.target.value })}
            />
            <Field
              label="Port"
              type="number"
              required
              min={1}
              max={65535}
              value={row.port}
              onChange={(event) => set(at, { port: event.target.value })}
            />
            <Field
              label="Only for this domain"
              autoCapitalize="none"
              placeholder="shop.example.com"
              hint={
                row.host.trim() && domains && !domains.includes(hostOf(row.host))
                  ? 'This project has no such domain yet. Check how it is written, or add it under Domains.'
                  : 'Can stay empty.'
              }
              value={row.host}
              onChange={(event) => set(at, { host: event.target.value })}
            />
            <Field
              label="Health check path"
              required
              hint="A deploy goes live when it answers."
              value={row.path}
              onChange={(event) => set(at, { path: event.target.value })}
            />
          </div>
          <Check
            label="It speaks only HTTPS inside"
            hint="For a program that refuses plain HTTP at this port. Its own certificate is not checked."
            checked={row.https ?? false}
            onChange={(event) => set(at, { https: event.target.checked })}
          />
          <Button
            look="danger-soft"
            className="self-start"
            aria-label={`Remove page ${at + 1}`}
            onClick={() => remove(at)}
          >
            Remove
          </Button>
        </fieldset>
      ))}
      <Button look="plain" onClick={() => add({ service: '', port: '', host: '', path: '/' })}>
        Add page
      </Button>
    </fieldset>
  )
}

/** Files that the Compose file uses with a path such as `./nginx.conf`. */
export function Files(props: RowsProps<FileRow> & { git?: boolean }) {
  const { set, remove, add } = useRows(props)
  return (
    <fieldset className="flex w-full flex-col items-start gap-3">
      <legend className="mb-1">{props.git ? 'Files of its own' : 'Files next to it'}</legend>
      <p className="text-muted">
        {props.git
          ? 'For a file that is not in the repository, such as ./secret.conf. It is used in place of one with the same path there. Paths start at the folder of the Compose file.'
          : 'For a file that the Compose file uses, such as ./nginx.conf.'}
      </p>
      {props.rows.map((row, at) => (
        <fieldset key={at} aria-label={`File ${at + 1}`} className="flex w-full flex-col gap-2">
          <Field
            label="Path"
            required
            autoCapitalize="none"
            placeholder="nginx.conf"
            value={row.path}
            onChange={(event) => set(at, { path: event.target.value })}
          />
          <CodeArea
            label="Content"
            value={row.text}
            onChange={(event) => set(at, { text: event.target.value })}
          />
          <Button
            look="danger-soft"
            className="self-start"
            aria-label={`Remove file ${at + 1}`}
            onClick={() => remove(at)}
          >
            Remove
          </Button>
        </fieldset>
      ))}
      <Button look="plain" onClick={() => add({ path: '', text: '' })}>
        Add file
      </Button>
    </fieldset>
  )
}

type RegistriesProps = {
  teamId: string
  chosen: string[]
  change: (chosen: string[]) => void
  /** Who gets the images of a login with this choice. */
  who?: string
}

/** The logins for private images. */
export function Registries({
  teamId,
  chosen,
  change,
  who = 'deploy this project, push to its repository or change its env vars',
}: RegistriesProps) {
  const can = useCan()
  const connections = api.useQuery('get', '/connections', { params: { query: { limit: 100 } } })
  if (!connections.data) return <Problem error={connections.error} />
  const all = connections.data.items.filter(
    (one) => one.kind === 'registry' && one.team_id === teamId,
  )
  const hidden = chosen.filter((id) => !all.some((one) => one.id === id)).length
  return (
    <fieldset className="flex flex-col items-start gap-2">
      <legend className="mb-1">Registries of its private images</legend>
      {all.map(({ id, name }) => (
        <Check
          key={id}
          label={name}
          checked={chosen.includes(id)}
          onChange={(event) =>
            change(event.target.checked ? [...chosen, id] : chosen.filter((one) => one !== id))
          }
        />
      ))}
      {hidden > 0 && (
        <p className="text-muted">
          It uses {hidden} {hidden === 1 ? 'registry' : 'registries'} that your role does not show.
        </p>
      )}
      <p className="text-muted">
        {all.length > 0
          ? `Everyone who can ${who} can use every image that the login can read.`
          : can('connections.create', { team_id: teamId })
            ? 'Public images need none. For private ones, add a registry under Connections first.'
            : 'Public images need none. For private ones, an Owner of the team can add a registry.'}
      </p>
    </fieldset>
  )
}

type FieldsProps = { settings?: ComposeSettings; error: unknown }

export function StackFields({ settings, error }: FieldsProps) {
  // The folders of a server belong to whoever runs it.
  const mayMount = useCan()('servers.mount')
  const folders = settings?.server_folders ?? []
  return (
    <>
      <Check
        label="Open its ports on the server"
        name="open_ports"
        defaultChecked={settings?.open_ports}
        hint="Everyone on the internet can then reach them, except those with 127.0.0.1 in front. Websites do not need it, but a game server does."
      />
      {mayMount && (
        <TextArea
          label="Folders of the server it may use"
          name="server_folders"
          rows={2}
          defaultValue={folders.join('\n')}
          placeholder="/mnt/films:ro"
          hint="One on each line, with :ro at its end to only read it. Everyone who can deploy this project, push to its repository or change its env vars can use them."
          error={error}
        />
      )}
      {!mayMount && folders.length > 0 && (
        <p className="text-muted">It may use these folders of the server: {folders.join(', ')}</p>
      )}
      <Field
        label="Memory in MB for each service"
        name="memory_mb"
        type="number"
        required
        min={16}
        defaultValue={settings?.memory_mb ?? 1024}
        hint="For those without a limit of their own in the file."
        error={error}
      />
      <Field
        label="Seconds until everything must work"
        name="timeout_seconds"
        type="number"
        required
        min={1}
        max={3600}
        defaultValue={settings?.timeout_seconds ?? 300}
        hint="A version that takes longer does not go live."
        error={error}
      />
    </>
  )
}

export function PathField({ path, error }: { path?: string | null; error: unknown }) {
  return (
    <Field
      label="Path of the Compose file"
      name="path"
      autoCapitalize="none"
      defaultValue={path ?? ''}
      placeholder="compose.yml"
      hint="In the repository, or in the folder of the app. Empty means one of the usual names. To put several together, write a colon between them, as in compose.yaml:compose.prod.yaml."
      error={error}
    />
  )
}
