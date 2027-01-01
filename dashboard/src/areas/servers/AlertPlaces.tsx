import {
  ChevronLeft,
  Bell,
  type LucideIcon,
  Plus,
  Mail,
  MessagesSquare,
  Send,
  Smartphone,
  Trash2,
  Webhook,
} from 'lucide-react'
import { Fragment, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { NotificationTarget, Provider } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, Select } from '../../ui/fields'
import { Tools } from '../../ui/Table'
import { useTeams } from '../connections/data'
import {
  changedSettings,
  needsSecrets,
  newSettings,
  savedValues,
  type Values,
} from '../connections/form'
import { ProviderFields } from '../connections/ProviderFields'
import { useRefresh } from '../projects/data'
import { type Choice, choiceOf, describeEvents, eventsOf, eventsToTick, WORKED } from './alert'
import { useAlertPlaces, useNotifiers } from './data'
import { Buttons, Details, Tabs } from './parts'
import { type Only, Scope, ScopeText } from './ScopeFields'

const NEW = 'new'

const signs: Record<string, LucideIcon> = {
  email: Mail,
  resend: Mail,
  pushover: Smartphone,
  gotify: Smartphone,
  ntfy: Smartphone,
  matrix: MessagesSquare,
  mattermost: MessagesSquare,
  teams: MessagesSquare,
  lark: MessagesSquare,
  slack: MessagesSquare,
  discord: MessagesSquare,
  telegram: MessagesSquare,
  webhook: Webhook,
}

/** Like `Tile`, with a sign for mail, a phone or a chat. */
function PlaceTile({ provider, small }: { provider: string; small?: boolean }) {
  const Sign = signs[provider] ?? Bell
  return (
    <span
      aria-hidden="true"
      className={`grid shrink-0 place-items-center rounded-md border border-line-strong/60 bg-selected bg-linear-to-b from-text/5 to-transparent ${small ? 'size-8' : 'size-10'}`}
    >
      <Sign size={small ? 16 : 18} />
    </span>
  )
}

/** The places on the left, and the chosen one beside them. On a phone only one of both shows. */
export default function AlertPlaces() {
  const places = useAlertPlaces()
  const kinds = useNotifiers()
  const can = useCan()
  const teams = useTeams().filter(({ id }) => can('notifications.create', { team_id: id }))
  const [picked, pick] = useState<string>()
  const [text, find] = useState('')
  const nameOf = ({ provider }: NotificationTarget) =>
    kinds.data?.find(({ id }) => id === provider)?.name ?? provider
  return (
    <Screen
      title="Where alerts go"
      about="Places that get a message when something breaks, and when it works again."
      actions={
        places.data &&
        picked !== NEW &&
        teams.length > 0 && (
          <Button onClick={() => pick(NEW)}>
            <Plus size={16} />
            Add a place
          </Button>
        )
      }
    >
      <Tabs />
      <Load query={places}>
        {(all) => {
          if (all.length === 0 && picked !== NEW) {
            return <Empty>No place gets alerts yet. They are only shown in the dashboard.</Empty>
          }
          const place = picked === NEW ? undefined : (all.find(({ id }) => id === picked) ?? all[0])
          const open = picked === NEW || all.some(({ id }) => id === picked)
          const wanted = text.trim().toLowerCase()
          const found = all.filter((one) =>
            [one.name, nameOf(one)].some((name) => name.toLowerCase().includes(wanted)),
          )
          return (
            // The space below keeps the notice with Undo off the button that saves.
            <div className="mb-20 grid overflow-hidden rounded-lg border border-line bg-panel shadow-card md:grid-cols-[18rem_minmax(0,1fr)]">
              <div
                className={`flex min-w-0 flex-col gap-3 border-line p-3 md:border-r ${open ? 'max-md:hidden' : ''}`}
              >
                <Tools label="Find a place" text={text} find={find} />
                {found.length === 0 && <p className="px-2 text-muted">Nothing found.</p>}
                <ul aria-label="Places" className="flex flex-col gap-1">
                  {found.map((one) => (
                    <li key={one.id}>
                      <button
                        type="button"
                        aria-current={one.id === place?.id}
                        className="flex w-full cursor-pointer items-center gap-3 rounded-md p-2 text-left transition-colors hover:bg-raised md:aria-[current=true]:bg-selected"
                        onClick={() => pick(one.id)}
                      >
                        <PlaceTile provider={one.provider} small />
                        <span className="min-w-0">
                          <span className="block truncate font-medium">{one.name}</span>
                          <span className="block truncate text-[13px] text-muted">
                            {nameOf(one)}
                            {one.events.length === 0
                              ? ', paused'
                              : one.only.length > 0 && ', only some apps'}
                          </span>
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
              <div className={`min-w-0 bg-raised/50 p-6 max-md:p-4 ${open ? '' : 'max-md:hidden'}`}>
                {open && (
                  <Button
                    look="quiet"
                    className="mb-4 -ml-3 md:hidden"
                    onClick={() => pick(undefined)}
                  >
                    <ChevronLeft size={16} />
                    All places
                  </Button>
                )}
                {place ? (
                  <Place
                    key={JSON.stringify(place)}
                    place={place}
                    kind={kinds.data?.find(({ id }) => id === place.provider)}
                  />
                ) : (
                  <Load query={kinds}>
                    {(items) => (
                      <NewPlace
                        kinds={items}
                        teams={teams}
                        close={() => pick(undefined)}
                        done={pick}
                      />
                    )}
                  </Load>
                )}
              </div>
            </div>
          )
        }}
      </Load>
    </Screen>
  )
}

function Place({ place, kind }: { place: NotificationTarget; kind: Provider | undefined }) {
  const [deleting, setDeleting] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const path = { params: { path: { id: place.id } } }
  const test = api.useMutation('post', '/notification-targets/{id}/test')
  const remove = api.useMutation('delete', '/notification-targets/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${place.name} was deleted.`, answer)
      await refresh()
    },
  })
  const change = can('notifications.update', place)
  return (
    <section aria-label={place.name} className="flex max-w-120 flex-col gap-6">
      <div className="flex flex-wrap items-center gap-3">
        <PlaceTile provider={place.provider} />
        <div className="min-w-0 flex-1">
          <h2 className="text-lg font-semibold wrap-anywhere">{place.name}</h2>
          <p className="text-muted">{kind?.name ?? place.provider}</p>
        </div>
        {change && (
          <Button
            look="plain"
            aria-label={`Send a test message to ${place.name}`}
            disabled={test.isPending}
            onClick={() => test.mutate(path)}
          >
            <Send size={16} />
            Send test
          </Button>
        )}
        {can('notifications.delete', place) && (
          <Button
            look="danger-soft"
            className="h-9 px-2.5"
            aria-label={`Delete ${place.name}`}
            title="Delete"
            onClick={() => setDeleting(true)}
          >
            <Trash2 size={16} />
          </Button>
        )}
      </div>
      <output className="empty:hidden">
        {test.isPending && 'Sending a test message…'}
        {test.data &&
          'arrived' in test.data &&
          (test.data.arrived
            ? 'The test message arrived.'
            : 'The test message is still on its way. Look for it there in a moment.')}
      </output>
      <Problem error={test.error} />
      {change && kind ? <EditPlace place={place} kind={kind} /> : <Saved {...{ place, kind }} />}
      {deleting && (
        <Confirm
          look="danger"
          title={`Delete ${place.name}?`}
          action="Delete place"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate(path)}
          close={() => {
            remove.reset()
            setDeleting(false)
          }}
        >
          <p>It gets no more alerts, so your team may miss that a site is down.</p>
        </Confirm>
      )}
    </section>
  )
}

/** What is saved, for people who may not change it. */
function Saved({ place, kind }: { place: NotificationTarget; kind: Provider | undefined }) {
  return (
    <Details
      items={[
        ...place.settings.map(({ name, secret, value }) => ({
          title: kind?.fields.find(({ id }) => id === name)?.name ?? name,
          value: secret ? 'Saved' : value,
        })),
        {
          title: 'What it is for',
          value: <ScopeText team={place.team_id} only={place.only} />,
          long: true,
        },
        { title: 'What it gets', value: describeEvents(place.events) },
      ]}
    />
  )
}

type NewPlaceProps = {
  kinds: Provider[]
  teams: { id: string; name: string }[]
  close: () => void
  done: (id: string) => void
}

function NewPlace({ kinds, teams, close, done }: NewPlaceProps) {
  const refresh = useRefresh()
  const [teamId, setTeamId] = useState('')
  const [kindId, setKindId] = useState('')
  const [name, setName] = useState('')
  const [values, setValues] = useState<Values>({})
  const [events, setEvents] = useState(['*'])
  const [only, setOnly] = useState<Only>([])
  const kind = kinds.find(({ id }) => id === kindId) ?? kinds[0]
  const team_id = teamId || teams[0]?.id
  // `gcTime` forgets the typed secrets when the form is closed.
  const create = api.useMutation('post', '/notification-targets', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`${name} was added.`, answer)
      await refresh()
      if ('id' in answer) done(answer.id)
      else close()
    },
  })
  if (!kind || !team_id) return <Problem error={new Error('There is no place to choose.')} />
  const { error } = create
  return (
    <form
      aria-label="Add a place"
      className="flex max-w-120 flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        const settings = newSettings(kind.fields, values)
        create.mutate({ body: { team_id, provider: kind.id, name, settings, events, only } })
      }}
    >
      <h2 className="text-lg font-semibold">Add a place</h2>
      {teams.length > 1 && (
        <Select
          label="Team"
          name="team_id"
          value={team_id}
          error={error}
          onChange={(event) => {
            setTeamId(event.target.value)
            setOnly([])
          }}
        >
          {teams.map((team) => (
            <option key={team.id} value={team.id}>
              {team.name}
            </option>
          ))}
        </Select>
      )}
      <Select
        label="Send them with"
        name="provider"
        value={kind.id}
        error={error}
        onChange={(event) => {
          setKindId(event.target.value)
          setValues({})
          create.reset()
        }}
      >
        {kinds.map((one) => (
          <option key={one.id} value={one.id}>
            {one.experimental ? `${one.name} (experimental)` : one.name}
          </option>
        ))}
      </Select>
      {kind.experimental && (
        <p className="text-muted">
          Experimental: this was not tried with a real account yet. Send a test message after you
          added it.
        </p>
      )}
      <Field
        label="Name"
        name="name"
        required
        value={name}
        hint="How you recognize it here, such as Team chat."
        error={error}
        onChange={(event) => setName(event.target.value)}
      />
      <ProviderFields fields={kind.fields} values={values} change={setValues} error={error} />
      <Scope key={team_id} team={team_id} only={only} change={setOnly} />
      <Events events={events} change={setEvents} />
      <Problem error={error} fields={shown(kind)} />
      <Buttons action="Add" disabled={create.isPending || !only} close={close} />
    </form>
  )
}

type EditPlaceProps = { place: NotificationTarget; kind: Provider }

function EditPlace({ place, kind }: EditPlaceProps) {
  const refresh = useRefresh()
  const [name, setName] = useState(place.name)
  const [events, setEvents] = useState(place.events)
  const [only, setOnly] = useState<Only>(place.only)
  const [values, setValues] = useState<Values>(() => savedValues(place))
  // `gcTime` forgets the typed secrets when the form is closed.
  const save = api.useMutation('patch', '/notification-targets/{id}', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`${name} was changed.`, answer)
      await refresh()
    },
  })
  const { error } = save
  const settings = changedSettings(place, kind.fields, values)
  const submit = () => {
    const body = {
      ...(name !== place.name && { name }),
      ...(Object.keys(settings).length > 0 && { settings }),
      ...(events.join() !== place.events.join() && { events }),
      ...(only && only.toSorted().join() !== place.only.join() && { only }),
    }
    if (Object.keys(body).length === 0) return
    save.mutate({ params: { path: { id: place.id } }, body })
  }
  return (
    <form
      aria-label={`Change ${place.name}`}
      className="flex flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        submit()
      }}
    >
      <Field
        label="Name"
        name="name"
        required
        value={name}
        error={error}
        onChange={(event) => setName(event.target.value)}
      />
      <ProviderFields
        fields={kind.fields}
        values={values}
        change={setValues}
        error={error}
        saved={place.settings.filter((field) => field.secret).map((field) => field.name)}
        again={needsSecrets(kind.fields, settings)}
      />
      <Scope team={place.team_id} only={only} change={setOnly} />
      <Events events={events} change={setEvents} />
      <Problem error={error} fields={shown(kind)} />
      <Button type="submit" look="plain" disabled={save.isPending || !only} className="self-start">
        Save
      </Button>
    </form>
  )
}

function Events({ events, change }: { events: string[]; change: (events: string[]) => void }) {
  const [choice, setChoice] = useState<Choice>(() => choiceOf(events))
  // Kept while another choice is made, so that nothing is lost by looking around.
  const [options] = useState(() => eventsToTick(events))
  const [ticked, setTicked] = useState(() =>
    events.filter((event) => event !== '*' && event !== WORKED),
  )
  const [worked, setWorked] = useState(() => events.includes(WORKED))
  const say = (what: Choice, which: string[], also: boolean) =>
    change([...eventsOf(what, which), ...(also && what !== 'none' ? [WORKED] : [])])
  const choose = (next: Choice) => {
    setChoice(next)
    say(next, ticked, worked)
  }
  const tick = (event: string, on: boolean) => {
    const next = on ? [...ticked, event] : ticked.filter((one) => one !== event)
    setTicked(next)
    say(choice, next, worked)
  }
  const choices: [Choice, string][] = [
    ['all', 'Everything'],
    ['some', 'Only what I choose'],
    ['none', 'Nothing for now'],
  ]
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="mb-2 font-medium">What it gets</legend>
      {choices.map(([value, label]) => (
        <Fragment key={value}>
          <Check
            type="radio"
            name="choice"
            label={label}
            checked={choice === value}
            onChange={() => choose(value)}
          />
          {value === 'some' && choice === 'some' && (
            <div className="flex flex-col gap-2 pl-6">
              {options.map(({ event, label: about }) => (
                <Check
                  key={event}
                  label={about}
                  checked={ticked.includes(event)}
                  onChange={({ target }) => tick(event, target.checked)}
                />
              ))}
              {ticked.length === 0 && !worked && (
                <p className="text-muted">Choose at least one, or it is paused.</p>
              )}
            </div>
          )}
        </Fragment>
      ))}
      {choice !== 'none' && (
        <div className="mt-2 border-t border-line pt-4">
          <Check
            label="Also when a deploy worked"
            checked={worked}
            onChange={({ target }) => {
              setWorked(target.checked)
              say(choice, ticked, target.checked)
            }}
          />
        </div>
      )}
    </fieldset>
  )
}

/** The fields that show their own error. */
const shown = (kind: Provider) => [
  'team_id',
  'provider',
  'name',
  ...kind.fields.map(({ id }) => id),
]
