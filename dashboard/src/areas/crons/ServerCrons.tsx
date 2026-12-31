import { useParams } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Empty, Screen } from '../../ui'
import { Crons } from './Crons'

/** Commands that run on a server itself. */
export default function ServerCrons() {
  const { serverId = '' } = useParams({ strict: false }) as { serverId?: string }
  const may = useCan()('servers.run')
  const server = api.useQuery('get', '/servers/{id}', { params: { path: { id: serverId } } })
  return (
    <Screen title={server.data ? `Scheduled jobs of ${server.data.name}` : 'Scheduled jobs'}>
      {may ? (
        <>
          <p className="text-muted">
            These commands run as root on the server itself, not in an app. Only an owner of the
            first team can add them.
          </p>
          <Crons at={{ crons: '/servers/{id}/crons', id: serverId }} mayChange maySeeRuns />
        </>
      ) : (
        <Empty>Only an owner of the first team can run commands on a server.</Empty>
      )}
    </Screen>
  )
}
