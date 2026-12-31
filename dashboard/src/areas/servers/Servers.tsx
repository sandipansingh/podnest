import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { Empty, Load, Screen } from '../../ui'
import { useServers } from './data'
import { State, Tabs } from './parts'
import { addressOf } from './server'

export default function Servers() {
  const servers = useServers()
  const can = useCan()
  return (
    <Screen
      title="Servers"
      actions={
        can('servers.create') && (
          <Link
            to="/servers/new"
            className="rounded-sm bg-button px-3 py-1.5 font-medium text-button-text"
          >
            Add server
          </Link>
        )
      }
    >
      <Tabs />
      <Load query={servers}>
        {(items) =>
          items.length === 0 ? (
            <Empty>There is no server that you can use.</Empty>
          ) : (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((server) => (
                <li key={server.id}>
                  <Link
                    to={`/servers/${server.id}`}
                    className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3"
                  >
                    <span className="min-w-0 break-words">{server.name}</span>
                    <span className="mr-auto min-w-0 break-all text-muted">
                      {server.kind === 'local' ? 'Podnest runs here' : addressOf(server)}
                    </span>
                    <State status={server.status} />
                  </Link>
                </li>
              ))}
            </ul>
          )
        }
      </Load>
    </Screen>
  )
}
