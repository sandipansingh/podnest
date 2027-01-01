import type { ServerDetails } from '../../api/schema'
import { Crons } from './Crons'

/** Commands that run on a server itself. */
export default function ServerCrons({ server }: { server: ServerDetails }) {
  return (
    <>
      <p className="max-w-prose text-muted">
        These commands run as root on the server itself, not in an app. Only an owner of the first
        team can add them.
      </p>
      <Crons at={{ crons: '/servers/{id}/crons', id: server.id }} mayChange maySeeRuns />
    </>
  )
}
