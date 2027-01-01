import { Link } from '@tanstack/react-router'
import { BellOff } from 'lucide-react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import { Button, buttonLook, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { ClosedAlerts, OpenAlerts } from './AlertLists'
import { useAlertPlaces, useAlerts } from './data'
import { Tabs } from './parts'

export default function Alerts() {
  const planned = codeOf(useAlerts('open').error) === 'not_built_yet'
  return (
    <Screen title="Alerts" about="What is wrong with your sites and servers, and what was.">
      <Tabs />
      <NobodyHears />
      <Section title="Now">
        <OpenAlerts />
      </Section>
      {!planned && (
        <>
          <Section title="Earlier">
            <ClosedAlerts />
          </Section>
          <Checks />
        </>
      )}
    </Screen>
  )
}

/** Alerts that go nowhere are easy to miss. */
function NobodyHears() {
  const places = useAlertPlaces()
  if (!places.data || places.data.some(({ events }) => events.length > 0)) return null
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-3 rounded-lg border border-line bg-raised px-5 py-4 shadow-card">
      <BellOff size={18} className="shrink-0 text-muted" />
      <div className="min-w-0 flex-1 basis-60">
        <p className="font-medium">Nobody gets a message</p>
        <p className="text-muted">Alerts are only shown here, because no place gets them.</p>
      </div>
      <Link to="/servers/alert-places" className={buttonLook('plain')}>
        Choose where they go
      </Link>
    </div>
  )
}

function Checks() {
  const can = useCan()
  const settings = api.useQuery('get', '/settings', {}, { enabled: can('settings.read') })
  const change = api.useMutation('patch', '/settings', {
    onSuccess: async (answer, { body }) => {
      const on = body.values['monitoring.enabled'] === true
      offerUndo(on ? 'Site checks were switched on.' : 'Site checks were switched off.', answer)
      await settings.refetch()
    },
  })
  const on = settings.data?.values['monitoring.enabled'] === true
  return (
    <Section title="What is checked">
      <List>
        <Row
          title="Servers and disks"
          about="A server that does not answer, and a disk that is more than 80% full."
        >
          <Status look="live">Always on</Status>
        </Row>
        <Row
          title="Site checks and usage"
          about="Opens every site, and measures processor and memory. You hear when a site is down, or when a server or an app runs out of memory or processor time. It is a switch, because it costs a little work."
        >
          {settings.data && <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>}
          {settings.data && can('settings.update') && (
            <Button
              look={on ? 'warn-soft' : 'go-soft'}
              disabled={change.isPending}
              aria-label={`${on ? 'Switch off' : 'Switch on'} site checks and usage`}
              onClick={() => change.mutate({ body: { values: { 'monitoring.enabled': !on } } })}
            >
              {on ? 'Switch off' : 'Switch on'}
            </Button>
          )}
        </Row>
      </List>
      <Problem error={change.error} />
    </Section>
  )
}
