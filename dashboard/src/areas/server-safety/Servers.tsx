import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Empty, Load, Screen } from '../../ui'

export default function Servers() {
  const can = useCan()
  const servers = api.useQuery('get', '/servers', { params: { query: { limit: 100 } } })
  if (!can('servers.protect')) {
    return (
      <Screen title="Server safety">
        <Empty>Only an owner of the first team can look after the safety of servers.</Empty>
      </Screen>
    )
  }
  return (
    <Screen title="Server safety">
      <p className="text-muted">Firewall, SSH, blocked addresses and updates of each server.</p>
      <Load query={servers}>
        {({ items }) => (
          <ul className="divide-y divide-line rounded-md border border-line bg-panel">
            {items.map((server) => (
              <li key={server.id}>
                <Link
                  to="/server-safety/$serverId"
                  params={{ serverId: server.id }}
                  className="block px-4 py-3 wrap-anywhere"
                >
                  {server.name}
                </Link>
              </li>
            ))}
          </ul>
        )}
      </Load>
    </Screen>
  )
}
