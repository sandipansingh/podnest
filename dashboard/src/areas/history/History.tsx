import { keepPreviousData, useInfiniteQuery, useMutation } from '@tanstack/react-query'
import { Bot, KeyRound, Server } from 'lucide-react'
import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { AuditEvent } from '../../api/schema'
import { Button, buttonLook, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { DayField } from '../../ui/DayField'
import { StateIcon } from '../../ui/State'
import { Status } from '../../ui/Status'
import { List, Row, Table, Tools } from '../../ui/Table'
import { SidePanel } from '../../ui/Window'
import { warningsOf } from '../copies/plan'
import { Warnings } from '../copies/Warnings'
import { useRefresh } from '../projects/data'
import { Face, Filter, Named, Section, time, When } from '../teams/parts'
import { Changes, Exact } from './Changes'
import { Keeping } from './Keeping'
import { exportAddress, readSearch, type Search } from './search'
import { actionInWords } from './words'

export default function History() {
  const [search, setSearch] = useState<Search>({})
  const [openId, setOpen] = useState<string>()
  const can = useCan()
  const events = useInfiniteQuery({
    queryKey: ['get', '/audit-events', search],
    queryFn: async ({ pageParam: after }) => {
      const query = { limit: 50, after, ...search }
      return (await client.GET('/audit-events', { params: { query } })).data!
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next ?? undefined,
    // The table stays while somebody types.
    placeholderData: keepPreviousData,
  })
  // Read again after a change, so the panel shows that something was taken back.
  const open = events.data?.pages.flatMap((page) => page.items).find(({ id }) => id === openId)
  return (
    <Screen
      title="History"
      about={`Who changed what, newest first.${can('audit.read') ? '' : ' You see what you did yourself.'}`}
      actions={
        <>
          <a
            className={buttonLook('plain')}
            href={exportAddress('csv', search)}
            title="What the search finds, for a spreadsheet"
            download
          >
            Save as CSV
          </a>
          <a
            className={`${buttonLook('plain')} max-md:hidden`}
            href={exportAddress('json', search)}
            title="What the search finds, for programs"
            download
          >
            Save as JSON
          </a>
        </>
      }
    >
      <Filters onSearch={setSearch} />
      <Load query={events}>
        {({ pages }) => (
          <Table
            label="History"
            rows={pages.flatMap((page) => page.items)}
            id={(event) => event.id}
            empty="Nothing was found."
            columns={[
              {
                title: 'Change',
                cell: (event) => {
                  const name = nameOf(event)
                  return (
                    <Named
                      about={
                        <span className="md:hidden">
                          <Exact text={whoOf(event)} />
                        </span>
                      }
                    >
                      <button
                        type="button"
                        className="cursor-pointer text-left font-medium wrap-anywhere hover:underline"
                        onClick={() => setOpen(event.id)}
                      >
                        {actionInWords(event.action)}
                        {name !== undefined && (
                          <span className="font-normal text-muted">
                            {' '}
                            <Exact text={name} />
                          </span>
                        )}
                      </button>
                    </Named>
                  )
                },
              },
              { title: 'Who', wideOnly: true, cell: (event) => <Who event={event} /> },
              {
                title: 'When',
                cell: (event) => (
                  <span className="text-muted">
                    <When at={event.at} />
                  </span>
                ),
              },
              {
                title: 'Address',
                wideOnly: true,
                cell: (event) => <span className="font-mono text-muted">{event.ip}</span>,
              },
              {
                title: 'Status',
                wideOnly: true,
                cell: (event) => <State event={event} />,
              },
            ]}
          />
        )}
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
      {can('audit.read') && <Check />}
      {can('settings.read') && <Keeping />}
      {open && <Details key={open.id} event={open} close={() => setOpen(undefined)} />}
    </Screen>
  )
}

const NOTHING = { q: '', actor_type: '', team_id: '', from: '', to: '' }

function Filters({ onSearch }: { onSearch: (search: Search) => void }) {
  const [fields, setFields] = useState(NOTHING)
  const teams = api.useQuery('get', '/me').data?.teams ?? []
  const names = new Map(teams.map((team) => [team.id, team.name]))
  const set = (name: keyof typeof NOTHING) => (event: { target: { value: string } }) =>
    setFields({ ...fields, [name]: event.target.value })
  useEffect(() => {
    const form = new FormData()
    for (const [name, value] of Object.entries(fields)) form.set(name, value)
    // Not with every letter that is typed.
    const timer = setTimeout(() => onSearch(readSearch(form)), 300)
    return () => clearTimeout(timer)
  }, [fields, onSearch])
  const day = (name: 'from' | 'to') => (value: string) => setFields({ ...fields, [name]: value })
  return (
    <search>
      <Tools
        label="Find a name, email or value"
        text={fields.q}
        find={(q) => setFields({ ...fields, q: q.slice(0, 200) })}
      >
        <Filter label="Who" value={fields.actor_type} onChange={set('actor_type')}>
          <option value="">Everyone</option>
          <option value="person">People</option>
          <option value="mcp">AI</option>
          <option value="api_key">API keys</option>
          <option value="system">Podnest itself</option>
        </Filter>
        {names.size > 1 && (
          <Filter label="Team" value={fields.team_id} onChange={set('team_id')}>
            <option value="">All teams</option>
            {[...names].map(([id, name]) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Filter>
        )}
        <div className="flex flex-wrap items-center gap-2 max-md:w-full max-md:flex-nowrap">
          <span className="text-muted">From</span>
          <DayField label="From" value={fields.from} max={fields.to} choose={day('from')} />
          <span className="text-muted">until</span>
          <DayField label="Until" value={fields.to} min={fields.from} choose={day('to')} />
        </div>
        {Object.values(fields).some(Boolean) && (
          <Button look="quiet" onClick={() => setFields(NOTHING)}>
            Clear
          </Button>
        )}
      </Tools>
    </search>
  )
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

const KINDS = {
  api_key: { icon: KeyRound, word: 'API key' },
  mcp: { icon: Bot, word: 'AI' },
  system: { icon: Server, word: 'By itself' },
}

const whoOf = (event: AuditEvent) =>
  event.actor_name ?? (event.actor_id ? 'Someone who is gone' : 'Podnest')

function Who({ event }: { event: AuditEvent }) {
  const kind = KINDS[event.actor_type as keyof typeof KINDS]
  const name = whoOf(event)
  // Two people can have the same name, and one who is gone has none here.
  const id = event.actor_name ? undefined : event.actor_id
  return (
    <Named
      icon={kind ? <Face icon={kind.icon} /> : <Face name={name} />}
      about={kind?.word ?? (id && <span className="font-mono">{id}</span>)}
    >
      <Exact text={name} />
    </Named>
  )
}

function State({ event }: { event: AuditEvent }) {
  if (event.undo?.state === 'undone') return <Status look="asleep">Taken back</Status>
  if (event.undo_of) return <Status look="asleep">Took a change back</Status>
  return null
}

function Details({ event, close }: { event: AuditEvent; close: () => void }) {
  const name = nameOf(event)
  const ids = [event.action, event.target_type, event.target_id].filter(Boolean).join(' · ')
  return (
    <SidePanel title={actionInWords(event.action)} status={<State event={event} />} close={close}>
      <List label="About this change">
        {name !== undefined && <Row title="Item" about={<Exact text={name} />} />}
        <Row title={<Who event={event} />}>
          <span className="text-muted">
            {time(event.at)}
            {event.ip && `, ${event.ip}`}
          </span>
        </Row>
      </List>
      {(event.before ?? event.after ?? null) !== null && (
        <Changes before={event.before} after={event.after} />
      )}
      <Undo event={event} name={name} />
      <section className="mt-auto border-t border-line pt-4 text-[13px] text-muted">
        <h3>For scripts</h3>
        <p className="font-mono wrap-anywhere">{ids}</p>
      </section>
    </SidePanel>
  )
}

/** Shows first what the server says about it. Taking a change back can also delete something. */
function Undo({ event, name }: { event: AuditEvent; name: string | undefined }) {
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const path = { id: event.id }
  const look = useMutation({
    gcTime: 0,
    mutationFn: async () => {
      const params = { path, query: { plan: true } }
      return (await client.POST('/audit-events/{id}/undo', { params })).data
    },
  })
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
      <Button
        look="plain"
        className="self-start"
        onClick={() => {
          look.mutate()
          setAsking(true)
        }}
      >
        Take back
      </Button>
      {asking && (
        <Confirm
          title={`Take back “${what}${name === undefined ? '' : `: ${name}`}”?`}
          action="Take back"
          {...(warningsOf(look.data).length > 0 && { look: 'warn' })}
          pending={!look.isSuccess || undo.isPending}
          error={look.error ?? undo.error}
          onConfirm={() => undo.mutate({ params: { path } })}
          close={() => {
            undo.reset()
            setAsking(false)
          }}
        >
          <p>
            Podnest makes it as it was before. If something newer is in the way, it says so and
            changes nothing.
          </p>
          <Warnings answer={look.data} />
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
      <List>
        <Row
          title="Look for changed or missing records"
          about="Podnest can prove that nobody touched them. It reads the history of the whole install, so only the first team may do it."
        >
          <output className="empty:absolute">
            {check.data?.ok && (
              <span className="flex items-center gap-2 text-live">
                <StateIcon look="live" />
                All {check.data.records} records are as they were written.
              </span>
            )}
            {check.data && !check.data.ok && (
              <span className="flex items-center gap-2 text-failed">
                <StateIcon look="failed" />
                Record {check.data.first_broken} was changed, or the one before it is missing.
              </span>
            )}
          </output>
          <Button look="plain" disabled={check.isFetching} onClick={() => check.refetch()}>
            {check.isFetching ? 'Checking…' : 'Check now'}
          </Button>
        </Row>
      </List>
      <Problem error={check.isFetching ? undefined : check.error} />
    </Section>
  )
}
