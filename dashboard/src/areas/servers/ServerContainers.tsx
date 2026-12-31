import type { ServerDetails } from '../../api/schema'
import { OnServer } from '../inspect/OnServer'

export default function ServerContainers({ server }: { server: ServerDetails }) {
  return <OnServer serverId={server.id} />
}
