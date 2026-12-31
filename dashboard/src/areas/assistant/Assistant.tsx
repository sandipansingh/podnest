import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Assistant as State } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { Chat } from './Chat'

export default function Assistant() {
  const teams = [
    ...new Map((api.useQuery('get', '/me').data?.teams ?? []).map((team) => [team.id, team.name])),
  ]
  const [chosen, setChosen] = useState<string>()
  const team_id = chosen ?? teams[0]?.[0]
  return (
    <Screen title="Assistant">
      <p className="text-muted">
        Experimental: this was not tried with a real AI provider yet. Check what it tells you.
      </p>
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
          <>
            {can('assistant.use', { team_id }) ? (
              <Chat team_id={team_id} />
            ) : (
              <Empty>
                You may not use the assistant, because each question can cost money. An Owner can
                give you a role with the permission assistant.use.
              </Empty>
            )}
            <Account state={state} team_id={team_id} mayChange={mayChange} />
          </>
        )
      }}
    </Load>
  )
}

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
    <Panel>
      <form
        className="flex max-w-lg flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const text = (name: string) => String(form.get(name))
          save.mutate({
            body: { team_id, url: text('url'), model: text('model'), key: text('key') },
          })
        }}
      >
        <p>
          The assistant is off. It answers questions about your projects and can change them for
          you. For that, it needs your own account at an AI provider, or a model that you run
          yourself.
        </p>
        <ul className="flex list-disc flex-col gap-1 pl-5 text-muted">
          <li>
            What it reads for an answer goes to this provider, such as names, settings and logs.
            Podnest leaves out the secret values it knows.
          </li>
          <li>The provider may ask for money for each question. Podnest does not.</li>
          <li>It can do only what you can do, and its risky changes wait for approval.</li>
        </ul>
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
        <Button type="submit" className="self-start" disabled={save.isPending}>
          Switch on
        </Button>
      </form>
    </Panel>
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
    <div className="flex flex-wrap items-center justify-between gap-3 border-t border-line pt-4">
      <p className="min-w-0 wrap-anywhere text-muted">
        It uses {state.model} at {state.url}. What it reads goes there.
      </p>
      {props.mayChange && (
        <Button look="plain" onClick={() => setAsking(true)}>
          Switch off
        </Button>
      )}
      {asking && (
        <Confirm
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
    </div>
  )
}
