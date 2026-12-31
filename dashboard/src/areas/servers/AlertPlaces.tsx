import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { NotificationTarget, Provider } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, Select } from '../../ui/fields'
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
import { type Choice, choiceOf, describeEvents, eventsOf, eventsToTick } from './alerts'
import { useAlertPlaces, useNotifiers } from './data'
import { Buttons, Tabs } from './parts'

export default function AlertPlaces() {
  const places = useAlertPlaces()
  const kinds = useNotifiers()
  const can = useCan()
  const teams = useTeams().filter(({ id }) => can('notifications.create', { team_id: id }))
  const [adding, setAdding] = useState(false)
  return (
    <Screen
      title="Where alerts go"
      actions={
        places.data &&
        !adding &&
        teams.length > 0 && <Button onClick={() => setAdding(true)}>Add a place</Button>
      }
    >
      <Tabs />
      {adding && (
        <Load query={kinds}>
          {(found) => <NewPlace kinds={found} teams={teams} close={() => setAdding(false)} />}
        </Load>
      )}
      <Load query={places}>
        {(items) =>
          items.length === 0 ? (
            <Empty>No place gets alerts yet. They are only shown in the dashboard.</Empty>
          ) : (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((place) => (
                <li key={place.id} className="px-4 py-3">
                  <Place place={place} kind={kinds.data?.find(({ id }) => id === place.provider)} />
                </li>
              ))}
            </ul>
          )
        }
      </Load>
    </Screen>
  )
}

function Place({ place, kind }: { place: NotificationTarget; kind: Provider | undefined }) {
  const [open, setOpen] = useState<'edit' | 'delete'>()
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
  if (open === 'edit' && kind) {
    return <EditPlace place={place} kind={kind} close={() => setOpen(undefined)} />
  }
  return (
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div className="flex min-w-0 grow flex-col gap-1 wrap-anywhere">
        <p className="font-medium">{place.name}</p>
        <p className="text-muted">{kind?.name ?? place.provider}</p>
        <p className="text-muted">{describeEvents(place.events)}</p>
        <dl className="text-muted">
          {place.settings.map(({ name, secret, value }) => (
            <div key={name} className="flex flex-wrap gap-x-2">
              <dt>{kind?.fields.find(({ id }) => id === name)?.name ?? name}:</dt>
              <dd>{secret ? 'saved' : value}</dd>
            </div>
          ))}
        </dl>
        <output>
          {test.isPending && 'Sending a test message…'}
          {test.data &&
            'arrived' in test.data &&
            (test.data.arrived
              ? 'The test message arrived.'
              : 'The test message is still on its way. Look for it there in a moment.')}
        </output>
        <Problem error={test.error} />
      </div>
      <div className="flex flex-wrap gap-2">
        {can('notifications.update', place) && (
          <>
            <Button
              look="plain"
              aria-label={`Send a test message to ${place.name}`}
              disabled={test.isPending}
              onClick={() => test.mutate(path)}
            >
              Send test
            </Button>
            {kind && (
              <Button
                look="plain"
                aria-label={`Change ${place.name}`}
                onClick={() => setOpen('edit')}
              >
                Change
              </Button>
            )}
          </>
        )}
        {can('notifications.delete', place) && (
          <Button
            look="plain"
            aria-label={`Delete ${place.name}`}
            onClick={() => setOpen('delete')}
          >
            Delete
          </Button>
        )}
      </div>
      {open === 'delete' && (
        <Confirm
          title={`Delete ${place.name}?`}
          action="Delete place"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate(path)}
          close={() => {
            remove.reset()
            setOpen(undefined)
          }}
        >
          <p>It gets no more alerts, so your team may miss that a site is down.</p>
        </Confirm>
      )}
    </div>
  )
}

type NewPlaceProps = {
  kinds: Provider[]
  teams: { id: string; name: string }[]
  close: () => void
}

function NewPlace({ kinds, teams, close }: NewPlaceProps) {
  const refresh = useRefresh()
  const [teamId, setTeamId] = useState('')
  const [kindId, setKindId] = useState('')
  const [name, setName] = useState('')
  const [values, setValues] = useState<Values>({})
  const [events, setEvents] = useState(['*'])
  const kind = kinds.find(({ id }) => id === kindId) ?? kinds[0]
  const team_id = teamId || teams[0]?.id
  // `gcTime` forgets the typed secrets when the form is closed.
  const create = api.useMutation('post', '/notification-targets', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`${name} was added.`, answer)
      await refresh()
      close()
    },
  })
  if (!kind || !team_id) return <Problem error={new Error('There is no place to choose.')} />
  const { error } = create
  return (
    <form
      aria-label="Add a place"
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const settings = newSettings(kind.fields, values)
        create.mutate({ body: { team_id, provider: kind.id, name, settings, events } })
      }}
    >
      {teams.length > 1 && (
        <Select
          label="Team"
          name="team_id"
          value={team_id}
          error={error}
          onChange={(event) => setTeamId(event.target.value)}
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
      <Events events={events} change={setEvents} />
      <Problem error={error} fields={shown(kind)} />
      <Buttons action="Add" disabled={create.isPending} close={close} />
    </form>
  )
}

type EditPlaceProps = { place: NotificationTarget; kind: Provider; close: () => void }

function EditPlace({ place, kind, close }: EditPlaceProps) {
  const refresh = useRefresh()
  const [name, setName] = useState(place.name)
  const [events, setEvents] = useState(place.events)
  const [values, setValues] = useState<Values>(() => savedValues(place))
  // `gcTime` forgets the typed secrets when the form is closed.
  const save = api.useMutation('patch', '/notification-targets/{id}', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`${name} was changed.`, answer)
      await refresh()
      close()
    },
  })
  const { error } = save
  const settings = changedSettings(place, kind.fields, values)
  const submit = () => {
    const body = {
      ...(name !== place.name && { name }),
      ...(Object.keys(settings).length > 0 && { settings }),
      ...(events.join() !== place.events.join() && { events }),
    }
    if (Object.keys(body).length === 0) return close()
    save.mutate({ params: { path: { id: place.id } }, body })
  }
  return (
    <form
      aria-label={`Change ${place.name}`}
      className="flex max-w-lg flex-col gap-4"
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
      <Events events={events} change={setEvents} />
      <Problem error={error} fields={shown(kind)} />
      <Buttons action="Save" disabled={save.isPending} close={close} />
    </form>
  )
}

function Events({ events, change }: { events: string[]; change: (events: string[]) => void }) {
  const [choice, setChoice] = useState<Choice>(() => choiceOf(events))
  // Kept while another choice is made, so that nothing is lost by looking around.
  const [options] = useState(() => eventsToTick(events))
  const [ticked, setTicked] = useState(() => events.filter((event) => event !== '*'))
  const choose = (next: Choice) => {
    setChoice(next)
    change(eventsOf(next, ticked))
  }
  const tick = (event: string, on: boolean) => {
    const next = on ? [...ticked, event] : ticked.filter((one) => one !== event)
    setTicked(next)
    change(next)
  }
  const choices: [Choice, string][] = [
    ['all', 'Everything'],
    ['some', 'Only what I choose'],
    ['none', 'Nothing for now'],
  ]
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="mb-1">What it gets</legend>
      {choices.map(([value, label]) => (
        <Check
          key={value}
          type="radio"
          name="choice"
          label={label}
          checked={choice === value}
          onChange={() => choose(value)}
        />
      ))}
      {choice === 'some' && (
        <div className="flex flex-col gap-2 pl-6">
          {options.map(({ event, label }) => (
            <Check
              key={event}
              label={label}
              checked={ticked.includes(event)}
              onChange={({ target }) => tick(event, target.checked)}
            />
          ))}
          {ticked.length === 0 && (
            <p className="text-muted">Choose at least one, or it is paused.</p>
          )}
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
