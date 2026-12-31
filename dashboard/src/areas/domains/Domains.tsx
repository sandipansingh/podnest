import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../../api/client'
import { Button, Empty, Load, Screen } from '../../ui'

/** The way to the domains of each app. */
export default function Domains() {
  const [after, setAfter] = useState<string>()
  const services = api.useQuery('get', '/services', { params: { query: { limit: 100, after } } })
  return (
    <Screen
      title="Domains"
      actions={
        <Link to="/domains/tunnel" className="underline">
          Cloudflare Tunnel
        </Link>
      }
    >
      <p className="text-muted">Choose an app to add a domain to it.</p>
      <Load query={services}>
        {({ items, next }) => {
          const apps = items.filter((service) => service.kind === 'app')
          return (
            <>
              {apps.length === 0 && !next && !after && (
                <Empty>You have no apps yet. Create one in a project first.</Empty>
              )}
              {apps.length > 0 && (
                <ul className="divide-y divide-line rounded-md border border-line bg-panel">
                  {apps.map((app) => (
                    <li key={app.id} className="flex flex-wrap gap-x-4 px-4 py-3">
                      <Link
                        to="/projects/$projectId/apps/$serviceId/domains"
                        params={{ projectId: app.project_id, serviceId: app.id }}
                        className="font-medium underline"
                      >
                        {app.name}
                      </Link>
                      {app.url && <span className="break-all text-muted">{app.url}</span>}
                    </li>
                  ))}
                </ul>
              )}
              {(next || after) && (
                <div className="flex gap-2">
                  {after && (
                    <Button look="plain" onClick={() => setAfter(undefined)}>
                      First page
                    </Button>
                  )}
                  {next && (
                    <Button look="plain" onClick={() => setAfter(next)}>
                      Next page
                    </Button>
                  )}
                </div>
              )}
            </>
          )
        }}
      </Load>
    </Screen>
  )
}
