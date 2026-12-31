import { Link } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import type { Server } from '../../api/schema'
import { buttonLook, Load, Screen } from '../../ui'
import { useNow } from '../../ui/now'
import { Table, Tools } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { useTeams } from '../connections/data'
import { ago } from '../deploys/words'
import { useServers, useUsage } from './data'
import { State, Tabs } from './parts'
import { addressOf, finds } from './server'
import { amountOf, isFresh, isFull, type Kind, KINDS, percent } from './usage'

export default function Servers() {
  const servers = useServers()
  const teams = useTeams()
  const can = useCan()
  const now = useNow()
  const [text, find] = useState('')
  const teamOf = ({ team_id }: Server) =>
    team_id ? (teams.find(({ id }) => id === team_id)?.name ?? 'One team') : 'Every team'
  return (
    <Screen
      title="Servers"
      about="The machines that build and run your apps."
      actions={
        can('servers.create') && (
          <Link to="/servers/new" className={buttonLook('main')}>
            <Plus size={16} />
            Add server
          </Link>
        )
      }
    >
      <Tabs />
      <Load query={servers}>
        {(all) => (
          <div className="flex flex-col gap-3">
            <Tools label="Find a server" text={text} find={find}>
              <p className="ml-auto text-muted tabular-nums">
                {all.length} {all.length === 1 ? 'server' : 'servers'}
              </p>
            </Tools>
            <Table
              label="Servers"
              rows={all.filter((server) => finds(server, text))}
              id={({ id }) => id}
              empty={text ? 'No server has this name.' : 'There is no server that you can use.'}
              columns={[
                {
                  title: 'Server',
                  cell: (server) => (
                    <div className="flex min-w-40 items-center gap-3">
                      <Tile name={server.name} size="small" />
                      <div className="min-w-0">
                        <Link to={`/servers/${server.id}`} className="hover:underline">
                          {server.name}
                        </Link>
                        <Where server={server} />
                      </div>
                    </div>
                  ),
                },
                { title: 'Status', cell: ({ status }) => <State status={status} /> },
                ...(['cpu', 'memory', 'disk'] as const).map((kind) => ({
                  title: KINDS[kind].title,
                  wideOnly: true,
                  cell: (server: Server) => <Used server={server} kind={kind} />,
                })),
                { title: 'Used by', wideOnly: true, cell: teamOf },
                {
                  title: 'Last answer',
                  wideOnly: true,
                  cell: ({ last_seen_at: at }) =>
                    at ? (
                      <span
                        className="whitespace-nowrap text-muted"
                        title={new Date(at).toLocaleString()}
                      >
                        {ago(at, now)}
                      </span>
                    ) : (
                      <None />
                    ),
                },
              ]}
            />
          </div>
        )}
      </Load>
    </Screen>
  )
}

function Where({ server }: { server: Server }) {
  const look = 'text-[13px] font-normal text-muted'
  if (server.kind === 'local') return <p className={look}>Podnest runs here</p>
  const [user, host] = addressOf(server)?.split('@') ?? []
  return (
    host && (
      <p className={`font-mono break-all ${look}`}>
        <span className="max-md:hidden">{user}@</span>
        {host}
      </p>
    )
  )
}

const None = () => <span className="text-muted">Not known</span>

/** The newest number, with a small bar if it is known how much the server has. */
function Used({ server, kind }: { server: Server; kind: Kind }) {
  const can = useCan()
  const now = useNow()
  const may = can('usage.read', server.team_id ? { team_id: server.team_id } : undefined)
  const newest = useUsage(server.id, 1, may).data?.items[0]
  if (!newest || !isFresh(newest, now)) return <None />
  const { used, total, part } = amountOf(newest, kind)
  const full = isFull(kind, part)
  return (
    <span className="flex items-center gap-2.5 whitespace-nowrap tabular-nums">
      {part !== undefined && <Bar part={part} full={full} />}
      {part !== undefined && kind === 'cpu' ? (
        <span title={`${used} of ${total}`}>{percent(part)}</span>
      ) : (
        <span title={full ? 'Almost full' : undefined}>
          <span className={full ? 'text-failed' : ''}>{used}</span>
          {full && <span className="sr-only">, almost full</span>}
          {total && <span className="text-muted"> / {total}</span>}
        </span>
      )}
    </span>
  )
}

const Bar = ({ part, full }: { part: number; full: boolean }) => (
  <span
    aria-hidden="true"
    className="h-1 w-10 shrink-0 overflow-hidden rounded-full bg-line-strong"
  >
    <span
      className={`block h-full rounded-full ${full ? 'bg-failed' : 'bg-text'}`}
      style={{ width: percent(part) }}
    />
  </span>
)
