import { useQueryClient } from '@tanstack/react-query'
import { Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { ApiError, api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, Select } from '../../ui/fields'
import { Window } from '../../ui/Window'
import { DOMAINS } from './data'
import { type Domain, type PartLine, readParts } from './domain'

type Props = { app: Service; domain: Domain; close: () => void }

/** Which other apps answer at paths of a domain. */
export function DomainParts({ app, domain, close }: Props) {
  const services = api.useQuery('get', '/services', { params: { query: { limit: 100 } } })
  return (
    <Window title={`Other apps at ${domain.host}`} close={close}>
      <Load query={services}>
        {({ items }) => <PartsForm {...{ app, domain, close }} apps={appsFor(app, items)} />}
      </Load>
    </Window>
  )
}

/** The server checks the rest: the team, and whether one has a login gate. */
const appsFor = (app: Service, all: Service[]) =>
  all.filter(
    ({ id, kind, server_id }) => kind === 'app' && id !== app.id && server_id === app.server_id,
  )

function PartsForm({ app, domain, apps, close }: Props & { apps: Service[] }) {
  const queries = useQueryClient()
  const [lines, setLines] = useState<PartLine[]>(() =>
    domain.parts.length > 0
      ? domain.parts.map((part, key) => ({
          key,
          path: part.path,
          app: part.service_id,
          port: part.port ? String(part.port) : '',
          strip: part.strip ?? false,
        }))
      : [emptyLine(0)],
  )
  const [mistake, setMistake] = useState<ApiError>()
  const change = api.useMutation('put', '/services/{id}/domains/{item}/parts', {
    onSuccess: async (answer) => {
      offerUndo(`${domain.host} was changed.`, answer)
      await queries.invalidateQueries(DOMAINS)
      close()
    },
  })
  const edit = (key: number, to: Partial<PartLine>) => {
    setMistake(undefined)
    setLines((all) => all.map((line) => (line.key === key ? { ...line, ...to } : line)))
  }

  const send = () => {
    const { parts, problem } = readParts(lines)
    setMistake(problem === undefined ? undefined : new ApiError('invalid', problem, 'parts'))
    if (problem !== undefined) return
    change.mutate({ params: { path: { id: app.id, item: domain.id } }, body: { parts } })
  }

  return (
    <form
      className="flex flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        send()
      }}
    >
      <p className="text-muted">
        {app.name} answers everywhere else. The other apps belong to the same team, run on the same
        server and have no login gate.
      </p>
      {lines.map(({ key, ...line }, at) => (
        <fieldset key={key} className="flex flex-col gap-3 border-t border-line pt-4">
          <legend className="sr-only">Path {at + 1}</legend>
          <div className="grid gap-3 sm:grid-cols-[1fr_1fr_6rem]">
            <Field
              label="Path"
              name={`path-${key}`}
              placeholder="/api"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              value={line.path}
              onChange={(event) => edit(key, { path: event.target.value })}
            />
            <Select
              label="App"
              name={`app-${key}`}
              value={line.app}
              onChange={(event) => edit(key, { app: event.target.value })}
            >
              <option value="">Choose an app</option>
              {line.app && !apps.some(({ id }) => id === line.app) && (
                <option value={line.app}>An app that is not in this list</option>
              )}
              {apps.map(({ id, name }) => (
                <option key={id} value={id}>
                  {name}
                </option>
              ))}
            </Select>
            <Field
              label="Port"
              name={`port-${key}`}
              type="number"
              min={1}
              max={65535}
              placeholder="Its own"
              value={line.port}
              onChange={(event) => edit(key, { port: event.target.value })}
            />
          </div>
          <div className="flex items-center justify-between gap-2">
            <Check
              label={`Leave ${line.path.trim() || 'the path'} out of what the app gets`}
              checked={line.strip}
              onChange={(event) => edit(key, { strip: event.target.checked })}
            />
            <Button
              look="danger-soft"
              aria-label={`Remove path ${at + 1}`}
              title="Remove"
              onClick={() => setLines((all) => all.filter((other) => other.key !== key))}
            >
              <Trash2 size={16} className="my-0.5" />
            </Button>
          </div>
        </fieldset>
      ))}
      <div>
        <Button
          look="plain"
          onClick={() =>
            setLines((all) => [...all, emptyLine(Math.max(-1, ...all.map(({ key }) => key)) + 1)])
          }
        >
          <Plus size={16} />
          Add a path
        </Button>
      </div>
      <Problem error={mistake ?? change.error} />
      <div className="flex justify-end gap-2">
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
        <Button type="submit" disabled={change.isPending}>
          Save
        </Button>
      </div>
    </form>
  )
}

const emptyLine = (key: number): PartLine => ({ key, path: '', app: '', port: '', strip: false })
