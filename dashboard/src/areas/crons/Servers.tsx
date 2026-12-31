import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Empty, Load, Screen } from '../../ui'

/** Chooses the server whose scheduled jobs are shown. */
export default function Servers() {
  const may = useCan()('servers.run')
  const servers = api.useQuery('get', '/servers', { params: { query: { limit: 100 } } })
  return (
    <Screen title="Server jobs">
      {may ? (
        <>
          <p className="text-muted">Commands that run at fixed times on a server itself.</p>
          <Load query={servers}>
            {({ items }) => (
              <ul className="divide-y divide-line rounded-md border border-line bg-panel">
                {items.map(({ id, name }) => (
                  <li key={id}>
                    <Link
                      to="/server-jobs/$serverId"
                      params={{ serverId: id }}
                      className="block px-4 py-3 wrap-anywhere"
                    >
                      {name}
                    </Link>
                  </li>
                ))}
              </ul>
            )}
          </Load>
        </>
      ) : (
        <Empty>Only an owner of the first team can run commands on a server.</Empty>
      )}
    </Screen>
  )
}
