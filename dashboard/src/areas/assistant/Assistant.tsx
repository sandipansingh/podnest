import { Coins, MessageSquare, Send, ShieldCheck } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Assistant as State } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { List } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { Chat } from './Chat'

export default function Assistant() {
  const teams = [
    ...new Map((api.useQuery('get', '/me').data?.teams ?? []).map((team) => [team.id, team.name])),
  ]
  const [chosen, setChosen] = useState<string>()
  const team_id = chosen ?? teams[0]?.[0]
  return (
    <Screen
      title="Assistant"
      about="Experimental: this was not tried with a real AI provider yet. Check what it tells you."
    >
      {teams.length > 1 && (
        <div className="max-w-sm">
          <Select label="Team" value={team_id} onChange={(event) => setChosen(event.target.value)}>
            {teams.map(([id, name]) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
        </div>
      )}
      {team_id && <OfTeam key={team_id} team_id={team_id} />}
    </Screen>
  )
}

function OfTeam({ team_id }: { team_id: string }) {
  const can = useCan()
  const mayChange = can('assistant.update', { team_id })
  const assistant = api.useQuery('get', '/assistant', { params: { query: { team_id } } })
  return (
    <Load query={assistant}>
      {(state) => {
        if (!state.on) {
          return mayChange ? (
            <SwitchOn team_id={team_id} />
          ) : (
            <Empty>The assistant is off. An Owner of this team can switch it on.</Empty>
          )
        }
        return (
          <div className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_20rem]">
            {can('assistant.use', { team_id }) ? (
              <Chat team_id={team_id} />
            ) : (
              <Empty>
                You may not use the assistant, because each question can cost money. An Owner can
                give you a role with the permission assistant.use.
              </Empty>
            )}
            <Account state={state} team_id={team_id} mayChange={mayChange} />
          </div>
        )
      }}
    </Load>
  )
}

const FACTS = [
  {
    icon: MessageSquare,
    title: 'What it does',
    about: 'It answers questions about your projects, and can change them for you.',
  },
  {
    icon: Send,
    title: 'What it reads goes to the provider',
    about:
      'Such as names, settings and logs. Podnest leaves out the secret values it knows. Conversations are not saved here.',
  },
  {
    icon: ShieldCheck,
    title: 'It can do only what you can do',
    about: 'Its risky changes wait until a person approves them.',
  },
  {
    icon: Coins,
    title: 'The provider may ask for money',
    about: 'For each question. Podnest does not.',
  },
]

function SwitchOn({ team_id }: { team_id: string }) {
  const refresh = useRefresh()
  // `gcTime` forgets the key when this form is closed.
  const save = api.useMutation('put', '/assistant', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo('The assistant was switched on.', answer)
      await refresh()
    },
  })
  const { error } = save
  return (
    <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,30rem)_minmax(0,1fr)]">
      <form
        className="flex flex-col gap-5 rounded-lg border border-line bg-panel p-6 shadow-card"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const text = (name: string) => String(form.get(name))
          save.mutate({
            body: { team_id, url: text('url'), model: text('model'), key: text('key') },
          })
        }}
      >
        <div>
          <h2 className="text-base font-semibold">The assistant is off.</h2>
          <p className="text-muted">
            It needs your own account at an AI provider, or a model that you run yourself.
          </p>
        </div>
        <Field
          label="Address"
          name="url"
          hint="Where the provider takes requests like OpenAI does. It often ends with /v1."
          placeholder="https://api.example.com/v1"
          autoCapitalize="none"
          spellCheck={false}
          required
          error={error}
        />
        <Field
          label="Model"
          name="model"
          hint="Its name, as the provider writes it. It must be able to use tools."
          autoCapitalize="none"
          spellCheck={false}
          required
          error={error}
        />
        <Field
          label="Key"
          name="key"
          type="password"
          autoComplete="off"
          hint="It is saved encrypted and never shown again. If your own model needs none, enter any word."
          required
          error={error}
        />
        <Problem error={error} fields={['url', 'model', 'key']} />
        <Button look="go" type="submit" className="self-start" disabled={save.isPending}>
          Switch on
        </Button>
      </form>
      <Section title="Before you switch it on">
        <List>
          {FACTS.map(({ icon: Icon, title, about }) => (
            <li key={title} className="flex gap-3 px-4 py-3">
              <Icon size={16} aria-hidden="true" className="mt-0.5 shrink-0 text-muted" />
              <div>
                <h3 className="font-medium">{title}</h3>
                <p className="text-muted">{about}</p>
              </div>
            </li>
          ))}
        </List>
      </Section>
    </div>
  )
}

function Account(props: { state: State; team_id: string; mayChange: boolean }) {
  const { state, team_id } = props
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const off = api.useMutation('delete', '/assistant', {
    onSuccess: async (answer) => {
      offerUndo('The assistant was switched off.', answer)
      setAsking(false)
      await refresh()
    },
  })
  return (
    <aside
      aria-label="What it uses"
      className="flex flex-col gap-4 rounded-lg border border-line bg-raised p-5 shadow-card"
    >
      <dl className="flex flex-col gap-3">
        <div>
          <dt className="text-muted">Model</dt>
          <dd className="wrap-anywhere">{state.model}</dd>
        </div>
        <div>
          <dt className="text-muted">What it reads goes to</dt>
          <dd className="font-mono wrap-anywhere">{state.url}</dd>
        </div>
      </dl>
      {props.mayChange && (
        <Button look="warn-soft" className="self-start" onClick={() => setAsking(true)}>
          Switch off
        </Button>
      )}
      {asking && (
        <Confirm
          look="warn"
          title="Switch the assistant off?"
          action="Switch off"
          pending={off.isPending}
          error={off.error}
          onConfirm={() => off.mutate({ params: { query: { team_id } } })}
          close={() => {
            off.reset()
            setAsking(false)
          }}
        >
          <p>Questions that are still running stop. To use another model, switch it on again.</p>
          <p>
            Undo can bring the account back, so Podnest keeps its key, encrypted. If the key leaked,
            end it at the provider.
          </p>
        </Confirm>
      )}
    </aside>
  )
}
