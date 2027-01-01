import { useParams } from '@tanstack/react-router'
import { RefreshCw } from 'lucide-react'
import { Suspense } from 'react'
import { useCan } from '../../api/access'
import type { ServerDetails } from '../../api/schema'
import { Button, Empty, Load, Problem, Screen } from '../../ui'
import { Tabs } from '../../ui/Tabs'
import { Tile } from '../../ui/Tile'
import { Trail } from '../../ui/Trail'
import { useCheck, useServer } from './data'
import { State } from './parts'
import { addressOf } from './server'
import { ServerOverview } from './ServerOverview'
import { linksOf, mayChange, serverTabs } from './tabs'

export default function ServerPage() {
  const { serverId = '' } = useParams({ strict: false })
  const server = useServer(serverId)
  return (
    <>
      <Trail steps={[{ to: '/servers', title: 'Servers' }]} />
      <Load query={server}>{(data) => <Page key={data.id} server={data} />}</Load>
    </>
  )
}

function Page({ server }: { server: ServerDetails }) {
  const { tab: path } = useParams({ strict: false }) as { tab?: string }
  const can = useCan()
  const check = useCheck(server.id)
  const tab = serverTabs.find((one) => one.path === path)
  const open = tab && (!tab.shown || tab.shown(can, server))
  return (
    <Screen
      title={server.name}
      icon={<Tile name={server.name} size="large" />}
      status={<State status={server.status} checking={server.checking} announce />}
      about={<Where server={server} />}
      actions={
        server.kind !== 'local' &&
        mayChange(can, server) && (
          <Button
            look={server.status === 'online' ? 'plain' : 'main'}
            disabled={check.isPending || server.checking}
            onClick={check.run}
          >
            <RefreshCw size={16} />
            Check server
          </Button>
        )
      }
    >
      <Tabs label="Parts of the server" tabs={linksOf(can, server)} />
      {server.checking && (
        <p className="text-muted">
          Podnest connects to it and installs Docker if it is missing. That can take some minutes.
        </p>
      )}
      {server.problem && <Problem error={new Error(server.problem)} />}
      <Problem error={check.error} />
      {!path ? (
        <ServerOverview server={server} />
      ) : tab && open ? (
        <Suspense>
          <tab.Component server={server} />
        </Suspense>
      ) : (
        <Empty>There is no such page.</Empty>
      )}
    </Screen>
  )
}

function Where({ server }: { server: ServerDetails }) {
  if (server.kind === 'local') return 'Podnest runs here'
  const address = addressOf(server)
  if (address) return <span className="font-mono text-[13px] break-all">{address}</span>
  return server.rented ? 'It has no address yet' : 'Only its owners see its address'
}
