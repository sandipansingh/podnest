import type { ServerDetails } from '../../api/schema'
import { Section } from '../../ui/Card'
import { ClosedAlerts, OpenAlerts } from './AlertLists'

export default function ServerAlerts({ server }: { server: ServerDetails }) {
  return (
    <>
      <Section title="Now">
        <OpenAlerts server_id={server.id} />
      </Section>
      <Section title="Earlier">
        <ClosedAlerts server_id={server.id} />
      </Section>
    </>
  )
}
