import { Link, useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { allows } from '../../api/access'
import { api } from '../../api/client'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, Select, TextArea } from '../../ui/fields'
import { formOf } from '../projects/settings'
import { Trail } from '../projects/tabs'
import { useRefreshServers } from './data'
import { newServerOf } from './server'

const EVERY_TEAM = 'every'

export default function NewServer() {
  const me = api.useQuery('get', '/me')
  return (
    <div>
      <Trail steps={[{ to: '/servers', title: 'Servers' }]} />
      <Screen title="Add server">
        <Load query={me}>
          {({ teams: roles }) => {
            const names = new Map(roles.map(({ id, name }) => [id, name]))
            const teams = [...names]
              .filter(([team_id]) => allows(roles, 'servers.create', { team_id }))
              .map(([id, name]) => ({ id, name }))
            return teams.length === 0 ? (
              <Empty>Your role does not allow adding servers.</Empty>
            ) : (
              <>
                <OverSsh teams={teams} />
                <Panel>
                  <p>
                    No server yet?{' '}
                    <Link to="/servers/order" className="underline">
                      Order one at a cloud host
                    </Link>
                  </p>
                </Panel>
              </>
            )
          }}
        </Load>
      </Screen>
    </div>
  )
}

function OverSsh({ teams }: { teams: { id: string; name: string }[] }) {
  const [ownKey, setOwnKey] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefreshServers()
  // `gcTime` forgets the typed secrets when the form is closed.
  const create = api.useMutation('post', '/servers', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo('The server was added.', answer)
      void refresh()
      if ('id' in answer) await navigate({ to: `/servers/${answer.id}` })
    },
  })
  const { error } = create
  return (
    <form
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = formOf(event.currentTarget)
        const team = form.team_id === EVERY_TEAM ? null : (form.team_id ?? null)
        create.mutate({ body: newServerOf(form, team) })
      }}
    >
      <p className="text-muted">
        Podnest signs in over SSH. It needs a server with Ubuntu 22.04, Ubuntu 24.04 or Debian 12,
        or any Linux that already has Docker 28 or newer.
      </p>
      <Field label="Name" name="name" required error={error} />
      <Field
        label="Address"
        name="host"
        required
        autoCapitalize="none"
        placeholder="203.0.113.7"
        hint="Its IP address or name."
        error={error}
      />
      <Field
        label="User"
        name="username"
        autoCapitalize="none"
        placeholder="root"
        hint="Others than root need sudo without a password."
        error={error}
      />
      <Field
        label="SSH port"
        name="port"
        type="number"
        min={1}
        max={65535}
        placeholder="22"
        error={error}
      />
      <Select
        label="Who can use it"
        name="team_id"
        hint="Only an owner of the first team can add a server for every team."
        error={error}
      >
        {teams.map((team) => (
          <option key={team.id} value={team.id}>
            {team.name}
          </option>
        ))}
        <option value={EVERY_TEAM}>Every team</option>
      </Select>
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1">How Podnest signs in</legend>
        <Check
          type="radio"
          name="key"
          label="With a new key"
          hint="You add it to the server in the next step."
          checked={!ownKey}
          onChange={() => setOwnKey(false)}
        />
        <Check
          type="radio"
          name="key"
          label="With a key that the server already accepts"
          checked={ownKey}
          onChange={() => setOwnKey(true)}
        />
      </fieldset>
      {ownKey && (
        <TextArea
          label="Private key"
          name="private_key"
          required
          hint="In OpenSSH's format, without a password. It is saved encrypted and never shown again."
          error={error}
        />
      )}
      <Problem
        error={error}
        fields={['name', 'host', 'username', 'port', 'team_id', ...(ownKey ? ['private_key'] : [])]}
      />
      <Button type="submit" disabled={create.isPending} className="self-start">
        Add server
      </Button>
    </form>
  )
}
