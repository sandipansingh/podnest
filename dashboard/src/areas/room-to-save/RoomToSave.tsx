import { Link } from '@tanstack/react-router'
import { api } from '../../api/client'
import type { RoomyApp } from '../../api/schema'
import { Empty, Load, Screen } from '../../ui'
import { List, Row } from '../../ui/Table'
import { findings, unknown } from './words'

/** Apps that take space on a server for nobody. Nothing here is changed by itself. */
export default function RoomToSave() {
  const found = api.useQuery('get', '/room-to-save')
  return (
    <Screen
      title="Room to save"
      about="Running apps that nobody visits, and apps that may use far more memory than they need. Podnest changes nothing by itself."
    >
      <Load query={found}>
        {(all) => (
          <>
            {all.apps.length === 0 ? (
              <Empty>
                {all.running === 0 ? 'No app runs yet.' : 'Podnest found nothing to save.'}
              </Empty>
            ) : (
              <List label="Room to save">
                {all.apps.map((app) => (
                  <Row
                    key={app.id}
                    title={
                      <AppLink app={app} tab="settings">
                        {app.name}
                      </AppLink>
                    }
                    about={
                      <>
                        {app.project_name}, {app.environment_name}
                        {findings(app).map(({ what, todo }) => (
                          <span key={what} className="mt-2 block max-w-prose">
                            <span className="block text-text">{what}</span>
                            {todo}
                          </span>
                        ))}
                      </>
                    }
                  >
                    {app.unvisited && (
                      <AppLink app={app} tab="visitors">
                        Visitors
                      </AppLink>
                    )}
                    {app.memory && (
                      <AppLink app={app} tab="usage">
                        Usage
                      </AppLink>
                    )}
                  </Row>
                ))}
              </List>
            )}
            {unknown(all).map((line) => (
              <p key={line} className="max-w-prose text-muted">
                {line}
              </p>
            ))}
          </>
        )}
      </Load>
    </Screen>
  )
}

function AppLink(props: { app: RoomyApp; tab: string; children: string }) {
  const { app, tab, children } = props
  const params = { projectId: app.project_id, serviceId: app.id, tab }
  return (
    <Link
      to="/projects/$projectId/apps/$serviceId/$tab"
      params={params}
      className="underline-offset-4 hover:underline"
    >
      {children}
    </Link>
  )
}
