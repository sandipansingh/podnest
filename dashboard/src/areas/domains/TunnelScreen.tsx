import { useQueryClient } from '@tanstack/react-query'
import { ExternalLink, Globe, RefreshCw, Server } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { components } from '../../api/schema'
import { Button, buttonLook, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Copy } from '../../ui/Copy'
import { Check } from '../../ui/fields'
import { StateLine } from '../../ui/State'
import { type Look, Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { Choices } from '../../ui/Tabs'
import { Steps, Window } from '../../ui/Window'
import { DomainTabs } from './parts'
import { LOCAL_SERVER, ORIGIN, type Tunnel } from './tunnel'

type Login = components['schemas']['TunnelLogin']
type Open = 'token' | 'off' | 'away' | undefined

const here = { params: { path: { id: LOCAL_SERVER } } }
const states: Record<string, { word: string; look: Look }> = {
  off: { word: 'Off', look: 'asleep' },
  connecting: { word: 'Connecting', look: 'building' },
  connected: { word: 'Connected', look: 'live' },
}

export default function TunnelScreen() {
  const [open, setOpen] = useState<Open>()
  const can = useCan()
  const mayChange = can('servers.update')
  const tunnel = api.useQuery('get', '/servers/{id}/tunnel', here, {
    refetchInterval: ({ state }) => (state.data?.state === 'connecting' ? 3_000 : 15_000),
  })
  const state = tunnel.data && (states[tunnel.data.state] ?? states.off)
  return (
    <Screen
      title="Cloudflare Tunnel"
      status={state && <Status look={state.look}>{state.word}</Status>}
      about="For a server that visitors cannot reach directly, for example at home."
      actions={
        tunnel.data &&
        mayChange &&
        (tunnel.data.on ? (
          <>
            <Button look="plain" onClick={() => setOpen('token')}>
              Change token
            </Button>
            <Button look="warn-soft" onClick={() => setOpen('off')}>
              Switch off
            </Button>
          </>
        ) : (
          <Button onClick={() => setOpen('token')}>Set up tunnel</Button>
        ))
      }
    >
      <DomainTabs />
      <Load query={tunnel}>
        {(data) => <Now tunnel={data} mayChange={mayChange} open={open} setOpen={setOpen} />}
      </Load>
    </Screen>
  )
}

type NowProps = {
  tunnel: Tunnel
  mayChange: boolean
  open: Open
  setOpen: (open: Open) => void
}

function Now({ tunnel, mayChange, open, setOpen }: NowProps) {
  const queries = useQueryClient()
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
  return (
    <>
      {tunnel.on ? <On tunnel={tunnel} /> : <HowItWorks mayChange={mayChange} />}
      <Section title="Which addresses work">
        <List>
          <Row
            title="Cloudflare's free certificate covers only one level below your domain"
            about="shop.example.com works, but shop.apps.example.com shows a certificate error. Give each app its own domain one level below, such as shop.example.com, or use a second domain as the apps domain."
          />
        </List>
      </Section>
      <Section title="When Cloudflare cannot be reached">
        <Panel>
          <Check
            label="If the tunnel is lost, let visitors reach the server directly"
            hint="This shows the server's address to everyone. While it is off, nobody can open your sites or this dashboard until the tunnel is back."
            checked={tunnel.open_when_away}
            disabled={!mayChange || setAway.isPending}
            onChange={() => (tunnel.open_when_away ? setDirect(false) : setOpen('away'))}
          />
        </Panel>
        {open !== 'away' && <Problem error={setAway.error} />}
      </Section>
      {open === 'away' && (
        <Confirm
          look="warn"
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
          look="warn"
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
      {open === 'token' && (
        <SwitchOn isOn={tunnel.on} reload={reload} close={() => setOpen(undefined)} />
      )}
    </>
  )
}

function On({ tunnel }: { tunnel: Tunnel }) {
  const byPodnest = tunnel.through === 'account'
  return (
    <>
      <Facts
        facts={[
          { title: 'Set up at Cloudflare by', value: byPodnest ? 'Podnest' : 'You' },
          { title: 'DNS records', value: byPodnest ? 'Podnest adds them' : 'You add them' },
          { title: 'Open ports', value: 'None needed' },
          {
            title: 'If the tunnel is lost',
            value: tunnel.open_when_away ? 'Visitors come directly' : 'The server stays closed',
          },
        ]}
      />
      {tunnel.problems.length > 0 && (
        <Section title="Does not work yet">
          <List>
            {tunnel.problems.map(({ host, message }) => (
              <Row key={`${host} ${message}`} title={host || 'The tunnel'} about={message}>
                <StateLine look="failed" word="Failed" />
              </Row>
            ))}
          </List>
        </Section>
      )}
      {tunnel.state === 'connecting' && (
        <Section title="Waiting for Cloudflare">
          <Panel>
            <p className="text-muted">
              This usually takes less than a minute. If it stays like this, check that the token is
              still valid, and that the server may open connections to port 7844.
            </p>
          </Panel>
        </Section>
      )}
      {!byPodnest && (
        <Section
          title="Add your addresses at Cloudflare"
          about="Add this dashboard and each of your domains to the tunnel there, with this address as their service."
        >
          <Copy text={ORIGIN} label="the address" />
        </Section>
      )}
    </>
  )
}

const how = [
  {
    Icon: Server,
    title: 'The server connects to Cloudflare',
    text: 'It opens the connection itself. No port has to be open, and no public address is needed.',
  },
  {
    Icon: Globe,
    title: 'Visitors come in through Cloudflare',
    text: 'All your domains and this dashboard are then reached only through the tunnel.',
  },
  {
    Icon: RefreshCw,
    title: 'Podnest keeps it running',
    text: 'It adds the DNS records, connects again by itself, and tells you what is wrong.',
  },
]

function HowItWorks({ mayChange }: { mayChange: boolean }) {
  return (
    <Section
      title="How it works"
      about={
        mayChange
          ? 'You need a Cloudflare account that has your domains.'
          : 'Only an owner of the first team can switch it on.'
      }
    >
      <ul className="grid gap-4 md:grid-cols-3 *:*:h-full">
        {how.map(({ Icon, title, text }) => (
          <li key={title}>
            <Panel>
              <Icon size={20} className="mb-4 text-muted" />
              <h3 className="text-base font-semibold">{title}</h3>
              <p className="mt-1 text-muted">{text}</p>
            </Panel>
          </li>
        ))}
      </ul>
    </Section>
  )
}

type Way = 'account' | 'tunnel'
const field = (way: Way) => (way === 'account' ? 'api_token' : 'tunnel_token')

type SwitchOnProps = { isOn: boolean; reload: () => Promise<void>; close: () => void }

function SwitchOn({ isOn, reload, close }: SwitchOnProps) {
  const [way, setWay] = useState<Way>('account')
  const switchOn = api.useMutation('put', '/servers/{id}/tunnel', {
    // The token must not stay in memory.
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(isOn ? 'The token was changed.' : 'The tunnel was switched on.', answer)
      close()
      await reload()
    },
  })
  const choose = (next: Way) => {
    setWay(next)
    switchOn.reset()
  }
  const create =
    way === 'account'
      ? {
          title: 'Create an API token at Cloudflare',
          children: (
            <Create to="https://dash.cloudflare.com/profile/api-tokens" name="Open API tokens">
              Choose a custom token with three permissions: Account, Cloudflare Tunnel: Edit. Zone,
              Zone: Read. Zone, DNS: Edit. Allow it only for the domains you use here.
            </Create>
          ),
        }
      : {
          title: 'Copy the token of your tunnel',
          children: (
            <Create to="https://dash.cloudflare.com/?to=/:account/tunnels" name="Open your tunnels">
              You can also paste the whole command that contains it.
            </Create>
          ),
        }
  const paste = {
    title: 'Paste it here',
    children: (
      <>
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
      </>
    ),
  }
  const then = {
    title: 'Visitors come only through Cloudflare',
    children: (
      <>
        {!isOn && <InTheWay byPodnest={way === 'account'} />}
        <p className="text-muted">
          Addresses that do not lead there stop working, also the one of this dashboard. If the
          token does not connect within 2 minutes, visitors can reach the server directly until it
          does. That way a wrong token does not lock you out.
        </p>
      </>
    ),
  }
  return (
    <Window
      title={isOn ? 'Change the token of the tunnel' : 'Set up a Cloudflare Tunnel'}
      wide
      close={close}
    >
      <Choices
        label="Who sets the tunnel up at Cloudflare?"
        choices={[
          { id: 'account', title: 'Podnest sets it up' },
          { id: 'tunnel', title: 'I made a tunnel myself' },
        ]}
        chosen={way}
        choose={choose}
      />
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const token = String(new FormData(event.currentTarget).get(field(way)) ?? '')
          const body: Login = { [field(way)]: token }
          switchOn.mutate({ ...here, body })
        }}
      >
        <Steps steps={[create, paste, then]} />
        <div className="flex justify-end gap-2 border-t border-line pt-4">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={switchOn.isPending}>
            {isOn ? 'Change token' : 'Switch on'}
          </Button>
        </div>
      </form>
    </Window>
  )
}

/** The addresses that go offline when the tunnel connects, because their DNS record stays. */
function InTheWay({ byPodnest }: { byPodnest: boolean }) {
  const addresses = api.useQuery('get', '/servers/{id}/tunnel/addresses', here, { retry: false })
  if (addresses.isPending)
    return <p className="text-muted">Looking for DNS records that are in the way…</p>
  const all = addresses.data ?? []
  const taken = all.filter(({ leads_to }) => leads_to.length > 0)
  const unknown = all.filter(({ known }) => !known).map(({ host }) => host)
  return (
    <>
      {taken.length > 0 && (
        <>
          <p>
            <strong>These addresses go offline when the tunnel connects.</strong> Their DNS records
            lead elsewhere, and Podnest does not change them.{' '}
            {byPodnest
              ? 'Delete these records at Cloudflare as soon as the tunnel is connected. Podnest then adds its own within about a minute.'
              : 'Change them as soon as the tunnel is connected, so that they lead into it.'}
          </p>
          <List>
            {taken.map(({ host, leads_to }) => (
              <Row key={host} title={host} about={`Leads to ${leads_to.join(', ')}`} />
            ))}
          </List>
        </>
      )}
      {(addresses.error || unknown.length > 0) && (
        <p>
          Podnest could not look up {unknown.length > 0 ? unknown.join(', ') : 'your addresses'}.
          Check their DNS records yourself before you switch the tunnel on.
        </p>
      )}
    </>
  )
}

function Create({ to, name, children }: { to: string; name: string; children: ReactNode }) {
  return (
    <>
      <p className="text-muted">{children}</p>
      <a href={to} target="_blank" rel="noreferrer" className={`self-start ${buttonLook('plain')}`}>
        <ExternalLink size={16} />
        {name}
      </a>
    </>
  )
}
