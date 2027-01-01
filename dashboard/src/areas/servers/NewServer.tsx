import { Link, useNavigate } from '@tanstack/react-router'
import { Cloud, KeyRound, Terminal } from 'lucide-react'
import { useState } from 'react'
import { allows } from '../../api/access'
import { api } from '../../api/client'
import { useFeatures } from '../../api/features'
import { Button, buttonLook, Empty, Field, Load, Problem } from '../../ui'
import { Copy } from '../../ui/Copy'
import { Select, TextArea } from '../../ui/fields'
import { Choices } from '../../ui/Tabs'
import { Steps, Window } from '../../ui/Window'
import type { Team } from '../connections/data'
import { formOf } from '../projects/settings'
import { useCheck, useRefreshServers, useServer, useServers } from './data'
import { State } from './parts'
import { commandFor, newServerOf, waysTo } from './server'
import Servers from './Servers'
import { Through } from './Through'

const EVERY_TEAM = 'every'
/** A window focuses what it finds first when it opens, unless a field asks for it. */
const first = (field: HTMLElement | null) => {
  field?.setAttribute('autofocus', '')
  field?.focus()
}

type Way = 'command' | 'key' | 'order'

/** A window over the list, with its own address. */
export default function NewServer() {
  const me = api.useQuery('get', '/me')
  const navigate = useNavigate()
  const [id, setId] = useState<string>()
  const close = () => void navigate({ to: '/servers' })
  return (
    <>
      <Servers />
      <Window title="Add server" wide close={close}>
        <Load query={me}>
          {({ teams: roles }) => {
            if (id) return <Connect id={id} close={close} />
            const names = new Map(roles.map(({ id: team, name }) => [team, name]))
            const teams = [...names]
              .filter(([team_id]) => allows(roles, 'servers.create', { team_id }))
              .map(([team, name]) => ({ id: team, name }))
            if (teams.length === 0) return <Empty>Your role does not allow adding servers.</Empty>
            return <Ways teams={teams} close={close} done={setId} />
          }}
        </Load>
      </Window>
    </>
  )
}

type WaysProps = { teams: Team[]; close: () => void; done: (id: string) => void }

function Ways(props: WaysProps) {
  const [way, setWay] = useState<Way>('command')
  const { has } = useFeatures()
  return (
    <>
      <Choices
        label="How to add it"
        chosen={way}
        choose={setWay}
        choices={[
          { id: 'command', title: 'One command', icon: Terminal },
          { id: 'key', title: 'Own key', icon: KeyRound },
          ...(has('rent_server')
            ? [{ id: 'order' as const, title: 'Order one', icon: Cloud }]
            : []),
        ]}
      />
      {way === 'order' ? (
        <>
          <p className="text-muted">
            No server yet? Podnest orders one with your own account at a cloud host. The host
            charges you, not Podnest. You see the price before you order.
          </p>
          <div className="flex justify-end gap-2">
            <Button look="plain" onClick={props.close}>
              Cancel
            </Button>
            <Link to="/servers/order" className={buttonLook('main')}>
              Choose a server
            </Link>
          </div>
        </>
      ) : (
        <Form key={way} ownKey={way === 'key'} {...props} />
      )}
    </>
  )
}

function Form({ ownKey, teams, close, done }: WaysProps & { ownKey: boolean }) {
  const refresh = useRefreshServers()
  // `gcTime` forgets the typed secrets when the form is closed.
  const create = api.useMutation('post', '/servers', {
    gcTime: 0,
    onSuccess: (answer) => {
      void refresh()
      if ('id' in answer) done(answer.id)
    },
  })
  const { error } = create
  const servers = useServers()
  const [team, setTeam] = useState(teams[0]?.id ?? EVERY_TEAM)
  const team_id = team === EVERY_TEAM ? null : team
  return (
    <form
      className="flex flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        const form = formOf(event.currentTarget)
        create.mutate({ body: newServerOf(form, team_id) })
      }}
    >
      <p className="text-muted">
        {ownKey
          ? 'Podnest signs in over SSH with a key that the server already accepts.'
          : 'Podnest makes a new key. You add it with one command, in the next step.'}
      </p>
      <div className="grid gap-5 sm:grid-cols-2">
        <Field ref={first} label="Name" name="name" required error={error} />
        <Field
          label="Address"
          name="host"
          required
          autoCapitalize="none"
          placeholder="203.0.113.7"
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
      </div>
      {ownKey && (
        <TextArea
          label="Private key"
          name="private_key"
          required
          hint="In OpenSSH's format, without a password. It is saved encrypted and never shown again."
          error={error}
        />
      )}
      <Select
        label="Who can use it"
        name="team_id"
        value={team}
        onChange={(event) => setTeam(event.target.value)}
        hint="Only an owner of the first team can add a server for every team."
        error={error}
      >
        {teams.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
        <option value={EVERY_TEAM}>Every team</option>
      </Select>
      <Through key={team} ways={waysTo(servers.data ?? [], team_id)} error={error} />
      <Problem
        error={error}
        fields={[
          'name',
          'host',
          'username',
          'port',
          'team_id',
          'via_id',
          ...(ownKey ? ['private_key'] : []),
        ]}
      />
      <div className="flex flex-wrap items-center justify-end gap-x-2 gap-y-4 border-t border-line pt-4">
        <p className="min-w-0 flex-1 basis-64 text-[13px] text-muted">
          Works with Ubuntu 22.04, 24.04 and 26.04, Debian 12 and 13, or any Linux that has Docker
          28 or newer.
        </p>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
        <Button type="submit" disabled={create.isPending}>
          Continue
        </Button>
      </div>
    </form>
  )
}

/** After it was saved: add the key, and let Podnest sign in. */
function Connect({ id, close }: { id: string; close: () => void }) {
  const query = useServer(id)
  const check = useCheck(id)
  return (
    <Load query={query}>
      {(server) => {
        const online = server.status === 'online' && !server.checking
        const busy = check.isPending || server.checking
        const wait = (
          <>
            <p className="text-muted">
              Podnest signs in and installs Docker if it is missing. That can take some minutes. You
              can close this window, it carries on.
            </p>
            <div className="flex flex-wrap items-center gap-3">
              <Button look={online ? 'plain' : 'main'} disabled={busy} onClick={check.run}>
                Check server
              </Button>
              <State status={server.status} checking={server.checking} quiet announce />
            </div>
            {server.problem && !busy && <Problem error={new Error(server.problem)} />}
            <Problem error={check.error} />
          </>
        )
        const run = server.public_key && (
          <>
            <p className="text-muted">As the user {server.username ?? 'root'}.</p>
            <Copy text={commandFor(server.public_key)} label="the command" />
          </>
        )
        return (
          <>
            <Steps
              steps={[
                ...(run ? [{ title: `Run this on ${server.name}`, children: run }] : []),
                { title: 'Let Podnest connect', children: wait },
              ]}
            />
            <div className="flex justify-end gap-2 border-t border-line pt-4">
              <Button look="plain" onClick={close}>
                Close
              </Button>
              <Link
                to="/servers/$serverId"
                params={{ serverId: id }}
                className={buttonLook(online ? 'main' : 'plain')}
              >
                Open the server
              </Link>
            </div>
          </>
        )
      }}
    </Load>
  )
}
