import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { components } from '../../api/schema'
import { Button, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { Copy } from './Copy'
import { LOCAL_SERVER, ORIGIN, type Tunnel } from './tunnel'

type Login = components['schemas']['TunnelLogin']

const here = { params: { path: { id: LOCAL_SERVER } } }
const states: Record<string, { word: string; look: string }> = {
  off: { word: 'Off', look: 'bg-asleep-bg text-asleep' },
  connecting: { word: 'Connecting', look: 'bg-building-bg text-building' },
  connected: { word: 'Connected', look: 'bg-live-bg text-live' },
}

export default function TunnelScreen() {
  const tunnel = api.useQuery('get', '/servers/{id}/tunnel', here, {
    refetchInterval: ({ state }) => (state.data?.state === 'connecting' ? 3_000 : 15_000),
  })
  return (
    <Screen
      title="Cloudflare Tunnel"
      actions={
        <Link to="/domains" className="underline">
          All domains
        </Link>
      }
    >
      <p className="max-w-prose text-muted">
        For a server that visitors cannot reach directly, for example at home. The server opens a
        connection to Cloudflare, and visitors come in through it. No port has to be open.
      </p>
      <Load query={tunnel}>{(data) => <Now tunnel={data} />}</Load>
    </Screen>
  )
}

function Now({ tunnel }: { tunnel: Tunnel }) {
  const queries = useQueryClient()
  const can = useCan()
  const [open, setOpen] = useState<'token' | 'off' | 'away'>()
  const reload = () => queries.invalidateQueries({ queryKey: ['get', '/servers/{id}/tunnel'] })
  const switchOff = api.useMutation('delete', '/servers/{id}/tunnel', {
    onSuccess: async (answer) => {
      setOpen(undefined)
      offerUndo('The tunnel was switched off.', answer)
      await reload()
    },
  })
  const setAway = api.useMutation('patch', '/servers/{id}/tunnel', {
    onSuccess: async (answer, { body }) => {
      setOpen(undefined)
      offerUndo(
        body.open_when_away
          ? 'Visitors may reach the server directly if the tunnel is lost.'
          : 'The server stays closed if the tunnel is lost.',
        answer,
      )
      await reload()
    },
  })
  const setDirect = (open_when_away: boolean) =>
    setAway.mutate({ ...here, body: { open_when_away } })
  const mayChange = can('servers.update')
  const state = states[tunnel.state] ?? states.off
  return (
    <>
      <Panel>
        <div className="flex flex-col gap-3">
          <p className="flex flex-wrap items-center gap-3">
            <output className={`rounded-sm px-2 py-0.5 ${state?.look}`}>{state?.word}</output>
            {tunnel.through === 'account' && 'Podnest looks after the tunnel at Cloudflare.'}
            {tunnel.through === 'tunnel' && 'You look after the tunnel at Cloudflare.'}
          </p>
          {tunnel.problems.map(({ host, message }) => (
            <p key={`${host} ${message}`} className="text-failed">
              {host && <strong className="font-medium">{host}: </strong>}
              {message}
            </p>
          ))}
          {tunnel.state === 'connecting' && (
            <p className="text-muted">
              This usually takes less than a minute. If it stays like this, check that the token is
              still valid, and that the server may open connections to port 7844.
            </p>
          )}
          {tunnel.through === 'tunnel' && (
            <div className="flex flex-col gap-1 text-muted">
              <p>
                Add this dashboard and each of your domains to the tunnel at Cloudflare, with this
                address as their service:
              </p>
              <Copy text={ORIGIN} label="the address" />
            </div>
          )}
          {tunnel.on && mayChange && open === undefined && (
            <div className="flex gap-2">
              <Button look="plain" onClick={() => setOpen('token')}>
                Change token
              </Button>
              <Button look="plain" onClick={() => setOpen('off')}>
                Switch off
              </Button>
            </div>
          )}
        </div>
      </Panel>
      <div className="flex flex-col gap-2">
        <Check
          label="If the tunnel is lost, let visitors reach the server directly"
          hint="This shows the server's address to everyone. While it is off, nobody can open your sites or this dashboard until the tunnel is back."
          checked={tunnel.open_when_away}
          disabled={!mayChange || setAway.isPending}
          onChange={() => (tunnel.open_when_away ? setDirect(false) : setOpen('away'))}
        />
        {open !== 'away' && <Problem error={setAway.error} />}
      </div>
      {open === 'away' && (
        <Confirm
          title="Let visitors reach the server directly if the tunnel is lost?"
          action="Allow it"
          pending={setAway.isPending}
          error={setAway.error}
          onConfirm={() => setDirect(true)}
          close={() => {
            setOpen(undefined)
            setAway.reset()
          }}
        >
          <p>
            When the tunnel is away for 2 minutes, everyone who knows this server&apos;s address can
            visit it directly. Do not allow it if the tunnel is there to hide or close the server.
          </p>
        </Confirm>
      )}
      {open === 'off' && (
        <Confirm
          title="Switch the Cloudflare Tunnel off?"
          action="Switch off"
          pending={switchOff.isPending}
          error={switchOff.error}
          onConfirm={() => switchOff.mutate(here)}
          close={() => setOpen(undefined)}
        >
          <p>
            Your sites and this dashboard can no longer be reached through Cloudflare. If this
            server has no public address, they go offline, and you cannot undo it from here.
          </p>
        </Confirm>
      )}
      {!mayChange && !tunnel.on && (
        <p className="text-muted">Only an owner of the first team can switch it on.</p>
      )}
      {mayChange && (!tunnel.on || open === 'token') && (
        <SwitchOn
          isOn={tunnel.on}
          reload={reload}
          close={tunnel.on ? () => setOpen(undefined) : undefined}
        />
      )}
    </>
  )
}

type SwitchOnProps = { isOn: boolean; reload: () => Promise<void>; close?: () => void }

function SwitchOn({ isOn, reload, close }: SwitchOnProps) {
  const [way, setWay] = useState<'account' | 'tunnel'>('account')
  const [login, setLogin] = useState<Login>()
  const switchOn = api.useMutation('put', '/servers/{id}/tunnel', {
    onSuccess: async (answer) => {
      setLogin(undefined)
      offerUndo(isOn ? 'The token was changed.' : 'The tunnel was switched on.', answer)
      await reload()
      close?.()
    },
    onError: () => setLogin(undefined),
  })
  const choose = (next: typeof way) => {
    setWay(next)
    switchOn.reset()
  }
  const action = isOn ? 'Change token' : 'Switch on'
  return (
    <>
      <form
        className="flex max-w-prose flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const token = String(new FormData(event.currentTarget).get(field(way)) ?? '')
          setLogin({ [field(way)]: token })
        }}
      >
        <fieldset className="flex flex-col gap-1">
          <legend className="mb-1">Who sets the tunnel up at Cloudflare?</legend>
          <Check
            label="Podnest, with an API token. It also adds the DNS records."
            type="radio"
            name="way"
            checked={way === 'account'}
            onChange={() => choose('account')}
          />
          <Check
            label="I made a tunnel there myself."
            type="radio"
            name="way"
            checked={way === 'tunnel'}
            onChange={() => choose('tunnel')}
          />
        </fieldset>
        {way === 'account' ? (
          <p className="text-muted">
            <a
              href="https://dash.cloudflare.com/profile/api-tokens"
              target="_blank"
              rel="noreferrer"
              className="underline"
            >
              Create an API token
            </a>{' '}
            with two permissions: Account, Cloudflare Tunnel, Edit. And Zone, DNS, Edit, for the
            domains you use here.
          </p>
        ) : (
          <p className="text-muted">
            <a
              href="https://dash.cloudflare.com/?to=/:account/tunnels"
              target="_blank"
              rel="noreferrer"
              className="underline"
            >
              Open your tunnel at Cloudflare
            </a>{' '}
            and copy its token. You can also paste the whole command that contains it.
          </p>
        )}
        <Field
          key={way}
          label={way === 'account' ? 'API token' : 'Tunnel token'}
          name={field(way)}
          type="password"
          autoComplete="off"
          required
          hint="It is saved encrypted and never shown again."
          error={switchOn.error}
        />
        <Problem error={switchOn.error} fields={[field(way)]} />
        <div className="flex gap-2">
          <Button type="submit" disabled={switchOn.isPending}>
            {action}
          </Button>
          {close && (
            <Button look="plain" onClick={close}>
              Cancel
            </Button>
          )}
        </div>
      </form>
      {login && (
        <Confirm
          title={isOn ? 'Change the token of the tunnel?' : 'Switch the Cloudflare Tunnel on?'}
          action={action}
          pending={switchOn.isPending}
          error={undefined}
          onConfirm={() => switchOn.mutate({ ...here, body: login })}
          close={() => setLogin(undefined)}
        >
          <p>
            Visitors then reach every site and this dashboard only through Cloudflare. Addresses
            that do not lead there stop working.
          </p>
          <p>
            If this token does not connect within 2 minutes, visitors can reach the server directly
            until it does. That way a wrong token does not lock you out.
          </p>
        </Confirm>
      )}
    </>
  )
}

const field = (way: 'account' | 'tunnel') => (way === 'account' ? 'api_token' : 'tunnel_token')
