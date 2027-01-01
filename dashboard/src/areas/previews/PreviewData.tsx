import { type FormEvent, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { api } from '../../api/client'
import type { Preview, Project, Service } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select, TextArea } from '../../ui/fields'
import { useRefresh, useServices } from '../projects/data'
import { linesOf, nameOf, sourcesFor } from './preview'

type Props = { app: Service; project: Project; mayChange: boolean }

/** Whether previews get a copy of a database with hidden data, instead of the real one. */
export function PreviewData({ app, project, mayChange }: Props) {
  const refresh = useRefresh()
  const [open, setOpen] = useState(false)
  const [stopping, setStopping] = useState(false)
  const here = { params: { path: { id: app.id } } }
  const settings = api.useQuery('get', '/services/{id}/previews/settings', here)
  const services = useServices(project.id)
  const sources = sourcesFor(app, services.data ?? [])
  const set = api.useMutation('put', '/services/{id}/previews/data', {
    onSuccess: async (answer) => {
      setOpen(false)
      offerUndo(`New previews of ${app.name} get a copy of the database.`, answer)
      await refresh()
    },
  })
  const stop = api.useMutation('delete', '/services/{id}/previews/data', {
    onSuccess: async (answer) => {
      setStopping(false)
      offerUndo(`New previews of ${app.name} use the real database.`, answer)
      await refresh()
    },
  })
  const close = () => {
    setOpen(false)
    setStopping(false)
    set.reset()
    stop.reset()
  }
  const save = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    const text = (name: string) => String(form.get(name))
    const body = {
      database_id: text('database_id'),
      keep: linesOf(text('keep')),
      hide: linesOf(text('hide')),
    }
    set.mutate({ ...here, body })
  }

  return (
    <section aria-labelledby="previews-data" className="flex flex-col gap-3">
      <h2 id="previews-data" className="font-medium">
        Data of previews
      </h2>
      <Load query={settings}>
        {({ data }) => {
          const source = services.data?.find(({ id }) => id === data?.database_id)
          return (
            <Panel>
              <div className="flex flex-col items-start gap-3">
                <p className="wrap-anywhere">
                  <strong className="font-medium">{data ? 'Copy: ' : 'Real database: '}</strong>
                  {data ? (
                    <>
                      each new preview gets its own copy of{' '}
                      {source ? (
                        <Link
                          to="/databases/$serviceId"
                          params={{ serviceId: source.id }}
                          className="underline"
                        >
                          {source.name}
                        </Link>
                      ) : (
                        'a database that is gone'
                      )}
                      , with personal data hidden.
                    </>
                  ) : (
                    'previews get the env vars of this app, with the login of its database, and its config files.'
                  )}
                </p>
                {data && (
                  <ul className="list-disc pl-5 text-muted">
                    <li>
                      The copy comes from the newest backup. A preview starts only when everything
                      is hidden. If that fails, it gets no data and does not run.
                    </li>
                    <li>
                      Texts, JSON, files and lists are hidden. Dates become 1 January. Numbers,
                      times and choices from a fixed list stay.
                    </li>
                    {Boolean(data.keep?.length) && (
                      <li className="wrap-anywhere">
                        These stay too: <span className="font-mono">{data.keep?.join(', ')}</span>
                      </li>
                    )}
                    {Boolean(data.hide?.length) && (
                      <li className="wrap-anywhere">
                        These are emptied:{' '}
                        <span className="font-mono">{data.hide?.join(', ')}</span>
                      </li>
                    )}
                    <li>
                      Such previews get no config files of the app, because a file can hold the
                      login of the real database.
                    </li>
                    <li>Pull requests from other repositories never get a copy.</li>
                  </ul>
                )}
                {!data && services.data && sources.length === 0 && (
                  <p className="text-muted">
                    To use a copy instead, this app needs a PostgreSQL, MySQL or MariaDB database in
                    the same environment.
                  </p>
                )}
                {mayChange && !open && (data || sources.length > 0) && (
                  <span className="flex flex-wrap gap-2">
                    {sources.length > 0 && (
                      <Button look="plain" onClick={() => setOpen(true)}>
                        {data ? 'Change the copy' : 'Use a copy with hidden data'}
                      </Button>
                    )}
                    {data && (
                      <Button look="plain" onClick={() => setStopping(true)}>
                        Use the real database
                      </Button>
                    )}
                  </span>
                )}
                {open && (
                  <form onSubmit={save} className="flex w-full max-w-120 flex-col gap-4">
                    <Select
                      label="Database"
                      name="database_id"
                      defaultValue={data?.database_id}
                      hint="An env var of the app has to lead to it. It needs a finished backup."
                    >
                      {sources.map(({ id, name }) => (
                        <option key={id} value={id}>
                          {name}
                        </option>
                      ))}
                    </Select>
                    <TextArea
                      label="Columns that stay"
                      name="keep"
                      rows={3}
                      defaultValue={data?.keep?.join('\n')}
                      placeholder={'orders.status\nproducts.*'}
                      hint="One in each line, as table.column. All other texts are hidden, so list what the app needs to work, such as a status. * is any text."
                      error={set.error}
                    />
                    <TextArea
                      label="Columns to empty"
                      name="hide"
                      rows={2}
                      defaultValue={data?.hide?.join('\n')}
                      placeholder="users.phone_number"
                      hint="For numbers and times that are personal, such as a phone number or a salary."
                      error={set.error}
                    />
                    <p className="text-muted">
                      Everyone who can push to the repository can read the copies. Previews that are
                      open now stay as they are.
                    </p>
                    <Problem error={set.error} fields={['keep', 'hide']} />
                    <span className="flex flex-wrap gap-2">
                      <Button type="submit" disabled={set.isPending}>
                        Save
                      </Button>
                      <Button look="plain" onClick={close}>
                        Cancel
                      </Button>
                    </span>
                  </form>
                )}
              </div>
              {stopping && (
                <Confirm
                  look="warn"
                  title={`Let new previews of ${app.name} use the real database?`}
                  action="Use the real database"
                  pending={stop.isPending}
                  error={stop.error}
                  onConfirm={() => stop.mutate(here)}
                  close={close}
                >
                  <p>
                    Everyone who can push to the repository can then read and change live data, if
                    the preview can reach the database. Open previews keep their copy.
                  </p>
                </Confirm>
              )}
            </Panel>
          )
        }}
      </Load>
    </section>
  )
}

/** Has the copy made again, for example after the first backup. */
export function Retry({ preview }: { preview: Preview }) {
  const refresh = useRefresh()
  const retry = api.useMutation('post', '/previews/{id}/data', { onSettled: refresh })
  return (
    <>
      <Button
        look="plain"
        aria-label={`Copy the data of ${nameOf(preview)} again`}
        disabled={retry.isPending}
        onClick={() => retry.mutate({ params: { path: { id: preview.id } } })}
      >
        Try again
      </Button>
      <Problem error={retry.error} />
    </>
  )
}
