import { Link } from '@tanstack/react-router'
import { Activity, Boxes, ChartLine, HardDrive, KeyRound, Server } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import type { ServerDetails, ServerUsage, Service } from '../../api/schema'
import { Load } from '../../ui'
import { Copy } from '../../ui/Copy'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { Tile } from '../../ui/Tile'
import { useTeams } from '../connections/data'
import { ago } from '../deploys/words'
import { useServices } from '../projects/data'
import { Chart, Span } from '../usage/Chart'
import { useServerHistory } from '../usage/data'
import { Measuring, Pick, PickTime } from '../usage/parts'
import { bytes, cores, type Hours } from '../usage/usage'
import { useHeaviest, useUsage } from './data'
import { MoveServices } from './MoveServices'
import { orderWord, priceOf } from './order'
import { Box, Details } from './parts'
import { commandFor, runsOn, workOf } from './server'
import { mayChange, mayMeasure } from './tabs'
import { amountOf, isFresh, isFull, type Kind, KINDS, percent, sizeOf, swapOf } from './usage'

/** The first tab: what the server is, what it does right now, and what runs on it. */
export function ServerOverview({ server }: { server: ServerDetails }) {
  const can = useCan()
  const waits = server.status === 'waiting' && !server.rented && server.public_key
  return (
    <div className="grid items-start gap-4 xl:grid-cols-[minmax(0,1fr)_19rem]">
      <div className="flex min-w-0 flex-col gap-4">
        {waits && mayChange(can, server) && (
          <AddKey publicKey={waits} username={server.username ?? 'root'} />
        )}
        <Summary server={server} />
        {mayMeasure(can, server) && <Usage server={server} />}
      </div>
      <Apps server={server} />
    </div>
  )
}

function AddKey({ publicKey, username }: { publicKey: string; username: string }) {
  return (
    <Box title="Let Podnest sign in" icon={KeyRound}>
      <div className="flex flex-col gap-3">
        <p className="text-muted">
          Run this command on the server as the user {username}. Then press “Check server”. You can
          skip it if the server already accepts the key.
        </p>
        <Copy text={commandFor(publicKey)} label="the command" />
      </div>
    </Box>
  )
}

function Summary({ server }: { server: ServerDetails }) {
  const now = useNow()
  const team = useTeams().find(({ id }) => id === server.team_id)
  const can = useCan()
  const newest = useUsage(server.id, 1, mayMeasure(can, server)).data?.items[0]
  const size = newest && sizeOf(newest)
  const { rented, last_seen_at: seen, builds_at_once: builds } = server
  return (
    <Box title="Summary" icon={Server}>
      <Details
        items={[
          {
            title: 'Used by',
            value: server.team_id ? (team?.name ?? 'One team') : 'Every team',
          },
          ...(size ? [{ title: 'Size', value: size }] : []),
          { title: 'Work', value: workOf(server) },
          { title: 'Builds side by side', value: builds },
          ...(seen
            ? [
                {
                  title: 'Last answer',
                  value: <span title={new Date(seen).toLocaleString()}>{ago(seen, now)}</span>,
                },
              ]
            : []),
          ...(rented
            ? [
                { title: 'Price', value: priceOf(rented.monthly_price) },
                { title: 'Order', value: orderWord(rented.order) },
              ]
            : []),
          ...(server.fingerprint
            ? [
                {
                  title: 'Its key',
                  long: true,
                  value: <span className="font-mono text-[13px]">{server.fingerprint}</span>,
                },
              ]
            : []),
        ]}
      />
    </Box>
  )
}

function Usage({ server }: { server: ServerDetails }) {
  const usage = useUsage(server.id, 1)
  const now = useNow()
  return (
    <Load query={usage}>
      {({ items }) => {
        const [newest] = items
        if (!newest) return <NotMeasured server={server} />
        const live = isFresh(newest, now)
        return (
          <>
            <div className="grid gap-4 lg:grid-cols-2">
              <Box title="Live" icon={Activity} about={live ? undefined : 'Not measured right now'}>
                <div className="flex flex-wrap justify-around gap-x-2 gap-y-6">
                  <Ring sample={newest} kind="cpu" live={live} />
                  <Ring sample={newest} kind="memory" live={live} />
                </div>
              </Box>
              <Disk sample={newest} />
            </div>
            <History server={server} />
          </>
        )
      }}
    </Load>
  )
}

function NotMeasured({ server }: { server: ServerDetails }) {
  const history = useServerHistory(server.id, 1)
  return <Load query={history}>{({ on }) => <Measuring on={on} some={false} />}</Load>
}

/** Three quarters of a circle that fill up. */
function Ring({ sample, kind, live }: { sample: ServerUsage; kind: Kind; live: boolean }) {
  const { used, total, part } = amountOf(sample, kind)
  const { title } = KINDS[kind]
  const circle = {
    cx: 60,
    cy: 60,
    r: 53,
    pathLength: 100,
    fill: 'none',
    strokeWidth: 8,
    strokeLinecap: 'round' as const,
    transform: 'rotate(135 60 60)',
  }
  const main = live && kind === 'cpu' && part !== undefined ? percent(part) : live ? used : '–'
  return (
    <div className="flex flex-col items-center gap-2">
      <div className="relative grid size-32 place-items-center">
        <svg viewBox="0 0 120 120" aria-hidden="true" className="absolute inset-0">
          <circle {...circle} strokeDasharray="75 100" className="stroke-selected" />
          {live && part !== undefined && part > 0 && (
            <circle {...circle} strokeDasharray={`${part * 75} 100`} className="stroke-text" />
          )}
        </svg>
        <p className="relative flex flex-col items-center">
          <span className="text-xl font-semibold">{main}</span>
          <span className="text-[13px] text-muted">{title}</span>
        </p>
      </div>
      {live && total && (
        <p className="text-muted">
          {kind === 'cpu' ? `${Number.parseFloat(used)} of ${total}` : `of ${total}`}
        </p>
      )}
      {live && kind === 'memory' && swapOf(sample) && (
        <p className="text-[13px] text-muted">{swapOf(sample)}</p>
      )}
    </div>
  )
}

const PIECES = Array.from({ length: 24 }, (_, at) => at / 24)

function Disk({ sample }: { sample: ServerUsage }) {
  const { used, total, part } = amountOf(sample, 'disk')
  const full = isFull('disk', part)
  return (
    <Box
      title="Disk"
      icon={HardDrive}
      actions={
        part !== undefined && (
          <>
            {full && <Status look="failed">Almost full</Status>}
            <span className="px-2 tabular-nums">{percent(part)}</span>
          </>
        )
      }
    >
      <p>
        <span className="text-xl font-semibold">{used}</span>
        {total && <span className="text-muted"> of {total}</span>}
      </p>
      {part !== undefined && (
        <div aria-hidden="true" className="mt-4 flex h-9 gap-1">
          {PIECES.map((from) => (
            <span
              key={from}
              className={`flex-1 rounded-[3px] ${from >= part ? 'bg-selected' : full ? 'bg-failed' : 'bg-text'}`}
            />
          ))}
        </div>
      )}
      <p className="mt-4 text-muted">
        An alert opens when it is more than 80% full. Podnest checks that all the time.
      </p>
    </Box>
  )
}

const SHOWN = (['cpu', 'memory', 'disk'] as const).map((id) => ({ id, title: KINDS[id].title }))

function History({ server }: { server: ServerDetails }) {
  const [kind, setKind] = useState<Kind>('cpu')
  const [hours, setHours] = useState<Hours>(1)
  const history = useServerHistory(server.id, hours)
  return (
    <Box
      title="History"
      icon={ChartLine}
      actions={<Pick label="What the chart shows" choices={SHOWN} chosen={kind} choose={setKind} />}
    >
      <div className="flex flex-col gap-5">
        <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
          <PickTime hours={hours} choose={setHours} />
          {history.data && history.data.items.length > 0 && <Span history={history.data} />}
        </div>
        <Load query={history}>
          {(found) =>
            found.items.length > 0 ? (
              <Chart history={found} kind={kind} />
            ) : (
              <p className="min-h-58 text-muted">Nothing was measured in this time.</p>
            )
          }
        </Load>
      </div>
    </Box>
  )
}

const kinds: Record<string, string> = {
  app: 'App',
  database: 'Database',
  compose: 'Compose project',
  template: 'One-click service',
}

const pageOf = ({ id, kind, project_id }: Service) =>
  kind === 'database' ? `/databases/${id}` : `/projects/${project_id}/apps/${id}`

function Apps({ server }: { server: ServerDetails }) {
  const services = useServices()
  const { data: heaviest } = useHeaviest(server.id)
  return (
    <Load query={services}>
      {(all) => {
        const here = runsOn(server.id, all, heaviest?.items)
        return (
          <Box
            title="Runs here"
            icon={Boxes}
            about={here.length || undefined}
            actions={<MoveServices server={server} services={all} />}
          >
            {here.length === 0 ? (
              <p className="text-muted">
                Nothing yet. Choose this server when you make an app or a database.
              </p>
            ) : (
              <ul className="-m-2 flex max-h-128 flex-col overflow-y-auto">
                {here.map(({ service, copy, usage }) => (
                  <li
                    key={service.id}
                    className="relative flex items-center gap-3 rounded-md p-2 transition-colors hover:bg-selected"
                  >
                    <Tile
                      of={[service.database?.engine, service.source?.kind, service.kind]}
                      size="small"
                    />
                    <div className="min-w-0 flex-1">
                      <Link
                        to={pageOf(service)}
                        className="block truncate font-medium after:absolute after:inset-0"
                      >
                        {service.name}
                      </Link>
                      <p className="text-[13px] text-muted">
                        {copy ? 'Copy' : (kinds[service.kind] ?? service.kind)}
                      </p>
                    </div>
                    {usage ? (
                      <p
                        className="shrink-0 text-right text-[13px] tabular-nums"
                        title={
                          service.copies_on?.length ? 'On all its servers together' : undefined
                        }
                      >
                        {bytes(usage.memory_bytes)}
                        <span className="block text-muted">{cores(usage.cpu_milli)}</span>
                      </p>
                    ) : (
                      heaviest && <p className="shrink-0 text-[13px] text-muted">Not measured</p>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </Box>
        )
      }}
    </Load>
  )
}
