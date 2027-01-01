import { Link, useParams } from '@tanstack/react-router'
import { type ReactNode, useState } from 'react'
import { api } from '../../api/client'
import { PLANNED, useFeatures } from '../../api/features'
import type { Feature, SafetyChange, SafetyReport } from '../../api/schema'
import { Button, Load, Problem, Screen, type Strong } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { TextArea } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { DailyLook } from './DailyLook'
import { Images } from './Images'
import { Part, time } from './Part'
import { readPorts, writePorts } from './ports'
import { isProtected } from './protected'

/** A change that a person is asked about. */
type Asked = {
  title: string
  action: string
  look?: Strong
  step: SafetyChange
  done: string
}

const ALL: Feature[] = ['server_protection', 'crowdsec', 'system_updates']

export default function ServerSafety() {
  const { serverId = '' } = useParams({ strict: false }) as { serverId?: string }
  const params = { path: { id: serverId } }
  const refresh = useRefresh()
  const server = api.useQuery('get', '/servers/{id}', { params })
  const safety = api.useQuery(
    'get',
    '/servers/{id}/safety',
    { params },
    {
      // Soon while something runs, and now and then because a change can take itself back.
      refetchInterval: ({ state }) => (state.data?.working ? 2_000 : 15_000),
    },
  )
  const look = api.useMutation('post', '/servers/{id}/safety/look', { onSuccess: refresh })
  const [asked, ask] = useState<Asked>()
  const { has } = useFeatures()
  const offered = ALL.some(has)
  return (
    <Screen title={server.data ? `Safety of ${server.data.name}` : 'Server safety'}>
      <Load query={safety}>
        {({ report, working, problem, daily_look }) => {
          const busy = working || look.isPending
          return (
            <>
              <div className="flex flex-wrap items-center gap-3">
                {(offered || (report && isProtected(report))) && (
                  <Button
                    look="plain"
                    disabled={busy}
                    onClick={() => look.mutate({ params, body: { refresh: true } })}
                  >
                    Look again
                  </Button>
                )}
                <output className="text-muted">
                  {working
                    ? 'Podnest is working on this server…'
                    : report
                      ? `Last look: ${time(report.at)}`
                      : offered &&
                        'Nobody has looked at this server yet. Looking changes nothing there.'}
                </output>
              </div>
              <Planned />
              <Problem error={look.error ?? (problem ? new Error(problem) : undefined)} />
              {report && <Report report={report} busy={busy} ask={ask} />}
              {report && (
                <DailyLook
                  serverId={serverId}
                  on={daily_look}
                  possible={report.can_change && report.can_update}
                />
              )}
            </>
          )
        }}
      </Load>
      <Images serverId={serverId} />
      <p>
        <Link
          to="/servers/$serverId/$tab"
          params={{ serverId, tab: 'scheduled-jobs' }}
          className="underline"
        >
          Scheduled jobs of this server
        </Link>
      </p>
      {asked && <Ask {...asked} serverId={serverId} close={() => ask(undefined)} />}
    </Screen>
  )
}

/** Shows what the server says about a change, and makes it after a yes. */
function Ask({ title, action, look, step, done, serverId, close }: Asked & AskProps) {
  const refresh = useRefresh()
  const path = { id: serverId }
  const plan = api.useQuery(
    'post',
    '/servers/{id}/safety/changes',
    { params: { path, query: { plan: true } }, body: step },
    { retry: false, staleTime: 0, gcTime: 0 },
  )
  const change = api.useMutation('post', '/servers/{id}/safety/changes', {
    onSuccess: async (answer) => {
      close()
      offerUndo(done, answer)
      await refresh()
    },
  })
  const warnings = plan.data && 'change' in plan.data ? plan.data.change.warnings : []
  return (
    <Confirm
      title={title}
      action={action}
      look={look}
      pending={plan.data === undefined || change.isPending}
      error={change.error ?? plan.error}
      onConfirm={() => change.mutate({ params: { path }, body: step })}
      close={close}
    >
      {plan.isPending && <p className="text-muted">Loading…</p>}
      {warnings.map((warning) => (
        <p key={warning} className="wrap-anywhere">
          {warning}
        </p>
      ))}
    </Confirm>
  )
}

type AskProps = { serverId: string; close: () => void }
type PartProps = { report: SafetyReport; busy: boolean; ask: (asked: Asked) => void }

function Report(props: PartProps) {
  const { report } = props
  return (
    <>
      <Waiting {...props} />
      <Part title="Open ports">
        <Ports report={report} />
      </Part>
      <Firewall {...props} key={writePorts(report.firewall.ports)} />
      <Ssh {...props} />
      <Guard {...props} />
      <CrowdSec {...props} />
      <Updates {...props} />
    </>
  )
}

/** The change that takes itself back. */
function Waiting({ report, busy, ask }: PartProps) {
  if (!report.pending) return null
  const what = report.pending.kind === 'firewall' ? 'The new firewall' : 'SSH without passwords'
  return (
    <Part title="Keep this change?">
      <p>
        {what} takes itself back at {time(report.pending.until)}. Open a new terminal and sign in to
        the server over SSH. If that works, keep the change.
      </p>
      <div className="flex flex-wrap gap-2">
        <Button
          disabled={busy}
          onClick={() =>
            ask({
              title: 'Did you sign in again?',
              action: 'Keep the change',
              step: { what: 'keep' },
              done: 'The change is being kept.',
            })
          }
        >
          Keep
        </Button>
        <Button
          look="warn-soft"
          disabled={busy}
          onClick={() =>
            ask({
              title: 'Take the change back?',
              action: 'Take it back',
              look: 'warn',
              step: { what: 'take_back' },
              done: 'The change is being taken back.',
            })
          }
        >
          Take back now
        </Button>
      </div>
    </Part>
  )
}

function Ports({ report }: { report: SafetyReport }) {
  if (report.open.length === 0) return <p className="text-muted">Nothing was found.</p>
  return (
    <div className="overflow-x-auto">
      <table className="w-full text-left">
        <thead className="text-muted">
          <tr>
            {['Port', 'Opened by', 'From outside'].map((title) => (
              <th key={title} scope="col" className="py-1 pr-4 font-normal">
                {title}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {report.open.map(({ port, protocol, by, docker, closed }) => (
            <tr key={`${port}/${protocol}/${by}`}>
              <td className="py-1 pr-4">
                {port}/{protocol}
              </td>
              <td className="py-1 pr-4 wrap-anywhere">
                {by}
                {docker && ' (container)'}
              </td>
              <td className="py-1">{closed ? 'Closed by the firewall' : 'Open'}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="mt-2 text-muted">
        Your provider may have a firewall of its own, which Podnest cannot see. The firewall below
        does not close ports of containers.
      </p>
    </div>
  )
}

const PARTS: [Feature, string][] = [
  ['server_protection', 'Switching on the firewall, SSH without passwords or Fail2ban'],
  ['crowdsec', 'Switching on CrowdSec'],
  ['system_updates', 'Updating the programs of a server'],
]

/** What is left out. A protection that is there already stays, and can be switched off. */
function Planned() {
  const { planned } = useFeatures()
  return PARTS.filter(([feature]) => planned(feature)).map(([feature, what]) => (
    <p key={feature} className="text-muted">
      {what} {PLANNED}
    </p>
  ))
}

function Firewall({ report, busy, ask }: PartProps) {
  const { has } = useFeatures()
  const { firewall } = report
  const [text, setText] = useState(writePorts(firewall.ports))
  const ports = readPorts(text)
  const waits = busy || !report.can_change || Boolean(report.pending)
  if (firewall.other) {
    return (
      <Part title="Firewall">
        <p>{firewall.other} already looks after this server, so Podnest leaves it alone.</p>
      </Part>
    )
  }
  return (
    <Part title={`Firewall: ${firewall.on ? 'on' : 'off'}`}>
      {(firewall.on || has('server_protection')) && (
        <>
          <TextArea
            label="Also open"
            rows={2}
            value={text}
            onChange={(event) => setText(event.target.value)}
            hint={
              ports
                ? 'SSH, 80 and 443 always stay open. Name others, such as 5432 or 51820/udp.'
                : 'Write ports such as 5432 or 51820/udp, with a comma between them.'
            }
          />
          <div className="flex flex-wrap gap-2">
            <Button
              disabled={waits || !ports}
              onClick={() =>
                ports &&
                ask({
                  title: firewall.on ? 'Change the firewall?' : 'Switch the firewall on?',
                  action: firewall.on ? 'Change it' : 'Switch it on',
                  look: firewall.on ? 'main' : 'go',
                  step: { what: 'firewall', on: true, ports },
                  done: 'The firewall is being changed.',
                })
              }
            >
              {firewall.on ? 'Change' : 'Switch on'}
            </Button>
            {firewall.on && (
              <Button
                look="warn-soft"
                disabled={waits}
                onClick={() =>
                  ask({
                    title: 'Switch the firewall off?',
                    action: 'Switch it off',
                    look: 'warn',
                    step: { what: 'firewall', on: false, ports: [] },
                    done: 'The firewall is being switched off.',
                  })
                }
              >
                Switch off
              </Button>
            )}
          </div>
        </>
      )}
    </Part>
  )
}

function Ssh({ report, busy, ask }: PartProps) {
  const { has } = useFeatures()
  const { ssh } = report
  const allowed = ssh.passwords
  const waits = busy || !report.can_change || Boolean(report.pending)
  return (
    <Part title="SSH">
      <p>
        {allowed === null || allowed === undefined
          ? 'Podnest could not find out whether SSH takes passwords.'
          : allowed
            ? 'SSH takes passwords, which others can guess.'
            : 'SSH takes only keys.'}
      </p>
      {ssh.working_keys.length > 0 && (
        <ul className="text-muted">
          {ssh.working_keys.map(({ user, fingerprint }) => (
            <li key={`${user} ${fingerprint}`} className="wrap-anywhere">
              {user} signed in with {fingerprint}
            </li>
          ))}
        </ul>
      )}
      {allowed && has('server_protection') && (
        <Toggle
          on
          disabled={waits}
          onClick={() =>
            ask({
              title: 'Switch passwords off for SSH?',
              action: 'Switch them off',
              look: 'warn',
              step: { what: 'passwords', on: false },
              done: 'Passwords are being switched off.',
            })
          }
        >
          Switch passwords off
        </Toggle>
      )}
      {ssh.managed && (
        <Toggle
          on={false}
          disabled={waits}
          onClick={() =>
            ask({
              title: 'Let SSH take passwords again?',
              action: 'Switch them on',
              look: 'go',
              step: { what: 'passwords', on: true },
              done: 'Passwords are being switched on.',
            })
          }
        >
          Switch passwords on
        </Toggle>
      )}
    </Part>
  )
}

function Guard({ report, busy, ask }: PartProps) {
  const { has } = useFeatures()
  const { on, blocked } = report.guard
  return (
    <Part title={`Fail2ban: ${on ? 'on' : 'off'}`}>
      <p className="text-muted">It blocks addresses that try many passwords.</p>
      <Blocked addresses={blocked} busy={busy} ask={ask} />
      {(on || has('server_protection')) && (
        <Toggle
          on={on}
          disabled={busy || !report.can_update}
          onClick={() =>
            ask({
              title: on ? 'Switch Fail2ban off?' : 'Switch Fail2ban on?',
              action: on ? 'Switch it off' : 'Switch it on',
              look: on ? 'warn' : 'go',
              step: { what: 'guard', on: !on },
              done: `Fail2ban is being switched ${on ? 'off' : 'on'}.`,
            })
          }
        >
          {on ? 'Switch off' : 'Switch on'}
        </Toggle>
      )}
    </Part>
  )
}

function CrowdSec({ report, busy, ask }: PartProps) {
  const { has } = useFeatures()
  const { on, other, blocked } = report.crowdsec
  if (other) {
    return (
      <Part title="CrowdSec">
        <p>CrowdSec, or a part of it, was already on this server, so Podnest leaves it alone.</p>
      </Part>
    )
  }
  return (
    <Part title={`CrowdSec: ${on ? 'on' : 'off'}`}>
      <p className="text-muted">
        It also blocks attackers over SSH that are slow or try many names. It sends nothing out.
      </p>
      <Blocked addresses={blocked} busy={busy} ask={ask} />
      {(on || has('crowdsec')) && (
        <Toggle
          on={on}
          disabled={busy || !report.can_update || Boolean(report.pending)}
          onClick={() =>
            ask({
              title: on ? 'Switch CrowdSec off?' : 'Switch CrowdSec on?',
              action: on ? 'Switch it off' : 'Switch it on',
              look: on ? 'warn' : 'go',
              step: { what: 'crowd_sec', on: !on },
              done: `CrowdSec is being switched ${on ? 'off' : 'on'}.`,
            })
          }
        >
          {on ? 'Switch off' : 'Switch on'}
        </Toggle>
      )}
    </Part>
  )
}

type BlockedProps = { addresses: string[] } & Pick<PartProps, 'busy' | 'ask'>

function Blocked({ addresses, busy, ask }: BlockedProps) {
  return addresses.map((address) => (
    <div key={address} className="flex items-center justify-between gap-3">
      <span className="wrap-anywhere">{address}</span>
      <Button
        look="plain"
        disabled={busy}
        aria-label={`Let ${address} in again`}
        onClick={() =>
          ask({
            title: `Let ${address} in again?`,
            action: 'Let it in',
            step: { what: 'unblock', address },
            done: 'The address is being let in again.',
          })
        }
      >
        Let in
      </Button>
    </div>
  ))
}

function Updates({ report, busy, ask }: PartProps) {
  const { has } = useFeatures()
  const offered = has('system_updates')
  const { updates } = report
  const security = updates.waiting.filter((update) => update.security).length
  const docker = updates.waiting.some((update) => update.docker)
  const others = updates.waiting.some((update) => !update.docker)
  const install = (withDocker: boolean) =>
    ask({
      title: withDocker ? 'Install all updates, also Docker?' : 'Install the updates?',
      action: 'Install',
      step: { what: 'install_updates', docker: withDocker },
      done: 'The updates are being installed.',
    })
  return (
    <Part title="Updates">
      {updates.restart_needed && (
        <p>Some updates count only after a restart. Podnest never restarts a server by itself.</p>
      )}
      <p>
        {!updates.known
          ? 'Podnest could not find out which updates there are.'
          : updates.waiting.length === 0
            ? 'Everything is up to date.'
            : `Waiting: ${updates.waiting.length}, of these for security: ${security}.`}
        {updates.checked_at && ` The server asked for new versions at ${time(updates.checked_at)}.`}
      </p>
      {updates.waiting.length > 0 && (
        <details>
          <summary className="cursor-pointer">Show them</summary>
          <ul className="mt-2 text-muted">
            {updates.waiting.map(({ name, from, to }) => (
              <li key={name} className="wrap-anywhere">
                {name}: {from} to {to}
              </li>
            ))}
          </ul>
        </details>
      )}
      <div className="flex flex-wrap gap-2">
        {others && offered && (
          <Button disabled={busy} onClick={() => install(false)}>
            Install without Docker
          </Button>
        )}
        {docker && offered && (
          <Button look="plain" disabled={busy} onClick={() => install(true)}>
            Install all, also Docker
          </Button>
        )}
        {(updates.automatic || offered) && (
          <Toggle
            on={updates.automatic}
            disabled={busy || !report.can_update}
            onClick={() => {
              const on = !updates.automatic
              ask({
                title: on ? 'Install security updates by themselves?' : 'Stop automatic updates?',
                action: on ? 'Switch on' : 'Switch off',
                look: on ? 'go' : 'warn',
                step: { what: 'automatic_updates', on },
                done: `Automatic updates are being switched ${on ? 'on' : 'off'}.`,
              })
            }}
          >
            {updates.automatic ? 'Switch automatic updates off' : 'Switch automatic updates on'}
          </Toggle>
        )}
      </div>
    </Part>
  )
}

function Toggle({
  on,
  ...props
}: {
  on: boolean
  disabled: boolean
  onClick: () => void
  children: ReactNode
}) {
  return (
    <div>
      <Button look={on ? 'warn-soft' : 'go-soft'} {...props} />
    </div>
  )
}
