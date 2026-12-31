import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import type { Alert } from '../../api/schema'
import { Button, Empty, Load, Panel, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { describeAlert, duration } from './alerts'
import { useAlertPlaces, useAlerts, useSubjects } from './data'
import { Tabs } from './parts'

export default function Alerts() {
  const open = useAlerts('open')
  const closed = useAlerts('closed')
  const planned = codeOf(open.error) === 'not_built_yet'
  return (
    <Screen title="Alerts">
      <Tabs />
      <NobodyHears />
      <Section title="Now">
        <Pages query={open} empty="Nothing is wrong right now." />
      </Section>
      {!planned && (
        <>
          <Section title="Earlier">
            <Pages query={closed} empty="There were no alerts yet." />
          </Section>
          <SiteChecks />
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
    <Panel>
      <p>
        Alerts are only shown here, because no place gets them.{' '}
        <Link to="/servers/alert-places" className="underline">
          Choose where they go
        </Link>
      </p>
    </Panel>
  )
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="flex flex-col gap-3">
      <h2 className="font-medium">{title}</h2>
      {children}
    </section>
  )
}

function Pages({ query, empty }: { query: ReturnType<typeof useAlerts>; empty: string }) {
  const subjects = useSubjects()
  return (
    <Load query={query}>
      {({ pages }) => {
        const items = pages.flatMap((page) => page.items)
        if (items.length === 0) return <Empty>{empty}</Empty>
        return (
          <>
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((alert) => (
                <Row
                  key={alert.id}
                  alert={alert}
                  subject={subjects.get(alert.service_id ?? alert.server_id ?? '')}
                />
              ))}
            </ul>
            {query.hasNextPage && (
              <Button
                look="plain"
                className="self-start"
                disabled={query.isFetchingNextPage}
                onClick={() => query.fetchNextPage()}
              >
                Show more
              </Button>
            )}
          </>
        )
      }}
    </Load>
  )
}

function Row({ alert, subject }: { alert: Alert; subject?: { name: string; to: string } }) {
  const text = describeAlert(alert, subject?.name)
  const at = new Date(alert.opened_at).toLocaleString()
  return (
    <li className="flex flex-wrap items-baseline gap-x-4 gap-y-1 px-4 py-3">
      <span className="mr-auto min-w-0 break-words">
        {subject ? (
          <Link to={subject.to} className="hover:underline">
            {text}
          </Link>
        ) : (
          text
        )}
      </span>
      <span className="text-muted">
        {alert.closed_at
          ? `${at}, for ${duration(alert.closed_at - alert.opened_at)}`
          : `Since ${at}`}
      </span>
    </li>
  )
}

function SiteChecks() {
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
      <p className="text-muted">
        Podnest always notices a server that does not answer and a disk that is more than 80% full.
        Checking every site and measuring how much CPU and memory apps use is a switch, because it
        costs a little work.
      </p>
      {settings.data && (
        <p className="flex flex-wrap items-center gap-3">
          <span>Site checks and usage are {on ? 'on' : 'off'}.</span>
          {can('settings.update') && (
            <Button
              look="plain"
              disabled={change.isPending}
              onClick={() => change.mutate({ body: { values: { 'monitoring.enabled': !on } } })}
            >
              {on ? 'Switch off' : 'Switch on'}
            </Button>
          )}
        </p>
      )}
      <Problem error={change.error} />
    </Section>
  )
}
