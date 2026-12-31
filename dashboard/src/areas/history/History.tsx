import { useInfiniteQuery } from '@tanstack/react-query'
import { type FormEvent, useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { AuditEvent } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { Section, time } from '../teams/parts'
import { Changes, Exact } from './Changes'
import { exportAddress, readSearch, type Search } from './search'
import { actionInWords } from './words'

export default function History() {
  const [search, setSearch] = useState<Search>({})
  const can = useCan()
  const events = useInfiniteQuery({
    queryKey: ['get', '/audit-events', search],
    queryFn: async ({ pageParam: after }) => {
      const query = { limit: 50, after, ...search }
      return (await client.GET('/audit-events', { params: { query } })).data!
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next ?? undefined,
  })
  return (
    <Screen title="History">
      <p className="text-muted">
        Who changed what, newest first.
        {!can('audit.read') && ' You see what you did yourself.'}
      </p>
      <SearchForm onSearch={setSearch} />
      <Load query={events}>
        {({ pages }) => {
          const items = pages.flatMap((page) => page.items)
          if (items.length === 0) return <Empty>Nothing was found.</Empty>
          return (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((event) => (
                <li key={event.id} className="px-4 py-3">
                  <Entry event={event} />
                </li>
              ))}
            </ul>
          )
        }}
      </Load>
      {events.hasNextPage && (
        <Button
          look="plain"
          className="self-start"
          disabled={events.isFetchingNextPage}
          onClick={() => events.fetchNextPage()}
        >
          Show older ones
        </Button>
      )}
      <Section title="Save as a file">
        <p className="text-muted">It holds what the search above finds.</p>
        <div className="flex flex-wrap gap-4">
          <a className="underline" href={exportAddress('csv', search)} download>
            For a spreadsheet (CSV)
          </a>
          <a className="underline" href={exportAddress('json', search)} download>
            For programs (JSON)
          </a>
        </div>
      </Section>
      {can('audit.read') && <Check />}
    </Screen>
  )
}

function SearchForm({ onSearch }: { onSearch: (search: Search) => void }) {
  const teams = api.useQuery('get', '/me').data?.teams ?? []
  const names = new Map(teams.map((team) => [team.id, team.name]))
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    onSearch(readSearch(new FormData(event.currentTarget)))
  }
  return (
    <search>
      {' '}
      <form
        className="flex flex-wrap items-end gap-3"
        onSubmit={submit}
        onReset={() => onSearch({})}
      >
        <Field
          label="Find"
          name="q"
          type="search"
          maxLength={200}
          placeholder="Name, email, value"
        />
        <Select label="Who" name="actor_type">
          <option value="">Everyone</option>
          <option value="person">People</option>
          <option value="mcp">AI</option>
          <option value="api_key">API keys</option>
          <option value="system">Podnest itself</option>
        </Select>
        {names.size > 1 && (
          <Select label="Team" name="team_id">
            <option value="">All teams</option>
            {[...names].map(([id, name]) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
        )}
        <Field label="From" name="from" type="date" />
        <Field label="Until" name="to" type="date" />
        <Button type="submit">Search</Button>
        <Button type="reset" look="plain">
          Clear
        </Button>
      </form>
    </search>
  )
}

const WHO: Record<string, string> = {
  api_key: 'the API key',
  mcp: 'an AI with the key',
  person: '',
  system: 'Podnest:',
}

/** The name of what was changed, if the record holds one. */
function nameOf(event: AuditEvent): string | undefined {
  for (const side of [event.after, event.before]) {
    const { name, email } = (side ?? {}) as { name?: unknown; email?: unknown }
    if (typeof name === 'string') return name
    if (typeof email === 'string') return email
  }
  return undefined
}

function Entry({ event }: { event: AuditEvent }) {
  const name = nameOf(event)
  const who = event.actor_name ?? (event.actor_id ? `someone who is gone (${event.actor_id})` : '')
  return (
    <details>
      <summary className="cursor-pointer">
        <span className="font-medium">{actionInWords(event.action)}</span>
        {name !== undefined && (
          <span className="break-words">
            {' '}
            <Exact text={name} />
          </span>
        )}
        <span className="block text-muted">
          {time(event.at)}
          {who && (
            <>
              {' '}
              by {WHO[event.actor_type]} <Exact text={who} />
            </>
          )}
          {event.undo?.state === 'undone' && '. Taken back.'}
          {event.undo_of && '. This took back an earlier change.'}
        </span>
      </summary>
      <div className="mt-3 flex flex-col items-start gap-3">
        {(event.before ?? event.after ?? null) !== null && (
          <div className="w-full">
            <Changes before={event.before} after={event.after} />
          </div>
        )}
        <p className="font-mono break-all text-muted">
          {[event.action, event.target_type, event.target_id, event.ip].filter(Boolean).join(' · ')}
        </p>
        <Undo event={event} name={name} />
      </div>
    </details>
  )
}

function Undo({ event, name }: { event: AuditEvent; name: string | undefined }) {
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const undo = api.useMutation('post', '/audit-events/{id}/undo', {
    onSuccess: async (answer) => {
      offerUndo('The change was taken back.', answer)
      await refresh()
      setAsking(false)
    },
  })
  if (event.undo?.state === 'impossible') {
    return <p className="text-muted">It cannot be taken back. {event.undo.reason}</p>
  }
  if (event.undo?.state !== 'possible') return null
  const what = actionInWords(event.action)
  return (
    <>
      <Button look="plain" onClick={() => setAsking(true)}>
        Take back
      </Button>
      {asking && (
        <Confirm
          title={`Take back “${what}${name === undefined ? '' : `: ${name}`}”?`}
          action="Take back"
          pending={undo.isPending}
          error={undo.error}
          onConfirm={() => undo.mutate({ params: { path: { id: event.id } } })}
          close={() => {
            undo.reset()
            setAsking(false)
          }}
        >
          <p>
            Podnest makes it as it was before. If something newer is in the way, it says so and
            changes nothing.
          </p>
          <Changes before={event.after} after={event.before} />
        </Confirm>
      )}
    </>
  )
}

/** The records form a chain, so a changed or missing one is found. */
function Check() {
  const check = api.useQuery('get', '/audit-events/check', {}, { enabled: false, gcTime: 0 })
  return (
    <Section title="Check the history">
      <p className="text-muted">
        Podnest can prove that nobody changed or removed a record. It reads the history of the whole
        install, so only the first team may do it.
      </p>
      <Button
        look="plain"
        className="self-start"
        disabled={check.isFetching}
        onClick={() => check.refetch()}
      >
        {check.isFetching ? 'Checking…' : 'Check now'}
      </Button>
      <output>
        {check.data?.ok && (
          <p className="text-live">All {check.data.records} records are as they were written.</p>
        )}
        {check.data && !check.data.ok && (
          <p className="text-failed">
            Record {check.data.first_broken} was changed, or the one before it is missing.
          </p>
        )}
      </output>
      <Problem error={check.isFetching ? undefined : check.error} />
    </Section>
  )
}
