import { Link } from '@tanstack/react-router'
import { ChevronRight, CircleCheck } from 'lucide-react'
import type { Alert } from '../../api/schema'
import { Button, Load, Panel } from '../../ui'
import { useNow } from '../../ui/now'
import { StateIcon } from '../../ui/State'
import { Table } from '../../ui/Table'
import { ago } from '../deploys/words'
import { describeAlert, duration } from './alert'
import { type Subject, useAlerts, useSubjects } from './data'

type Props = {
  /** Only the alerts of this server. */
  server_id?: string
}

/** What is wrong right now, or that nothing is. */
export function OpenAlerts({ server_id }: Props) {
  const query = useAlerts('open')
  const subjects = useSubjects()
  const now = useNow()
  return (
    <Load query={query}>
      {({ pages }) => {
        const items = pick(pages, server_id)
        if (items.length === 0 && !query.hasNextPage) {
          return (
            <Panel>
              <p className="flex items-center gap-3 font-medium">
                <CircleCheck size={18} className="text-live" />
                Nothing is wrong right now.
              </p>
            </Panel>
          )
        }
        return (
          <>
            <ul className="divide-y divide-failed/20 rounded-lg border border-failed/30 bg-failed-bg/30">
              {items.map((alert) => (
                <li
                  key={alert.id}
                  className="group relative flex items-center gap-3 px-5 py-4 has-[a]:hover:bg-failed-bg/40"
                >
                  <StateIcon look="failed" size={18} />
                  <p className="min-w-0 flex-1 font-medium wrap-anywhere">
                    <About alert={alert} subject={subjects.get(subjectOf(alert))} wide />
                  </p>
                  <span
                    className="shrink-0 text-muted"
                    title={new Date(alert.opened_at).toLocaleString()}
                  >
                    {ago(alert.opened_at, now)}
                  </span>
                  {subjects.has(subjectOf(alert)) && (
                    <ChevronRight
                      size={16}
                      className="shrink-0 text-muted transition-transform group-hover:translate-x-0.5"
                    />
                  )}
                </li>
              ))}
            </ul>
            <More query={query} />
          </>
        )
      }}
    </Load>
  )
}

/** What was wrong before. */
export function ClosedAlerts({ server_id }: Props) {
  const query = useAlerts('closed')
  const subjects = useSubjects()
  const now = useNow()
  return (
    <Load query={query}>
      {({ pages }) => (
        <>
          <Table
            label="Earlier alerts"
            rows={pick(pages, server_id)}
            id={({ id }) => id}
            empty="There were no alerts yet."
            columns={[
              {
                title: 'What was wrong',
                cell: (alert) => <About alert={alert} subject={subjects.get(subjectOf(alert))} />,
              },
              {
                title: 'Lasted',
                cell: ({ opened_at, closed_at }) => (
                  <span className="whitespace-nowrap">
                    {closed_at ? duration(closed_at - opened_at) : ''}
                  </span>
                ),
              },
              {
                title: 'Started',
                wideOnly: true,
                right: true,
                cell: ({ opened_at }) => (
                  <span className="text-muted" title={new Date(opened_at).toLocaleString()}>
                    {ago(opened_at, now)}
                  </span>
                ),
              },
            ]}
          />
          <More query={query} />
        </>
      )}
    </Load>
  )
}

const pick = (pages: { items: Alert[] }[], server_id: string | undefined) =>
  pages.flatMap(({ items }) => items).filter((alert) => !server_id || alert.server_id === server_id)

const subjectOf = ({ service_id, server_id }: Alert) => service_id ?? server_id ?? ''

type AboutProps = {
  alert: Alert
  subject?: Subject
  /** The whole row is the link. */
  wide?: boolean
}

function About({ alert, subject, wide }: AboutProps) {
  const text = describeAlert(alert, subject?.name)
  if (!subject) return text
  return (
    <>
      <Link to={subject.to} className={wide ? 'after:absolute after:inset-0' : 'hover:underline'}>
        {text}
      </Link>
      {subject.project && <span className="block font-normal text-muted">{subject.project}</span>}
    </>
  )
}

function More({ query }: { query: ReturnType<typeof useAlerts> }) {
  if (!query.hasNextPage) return null
  return (
    <Button
      look="plain"
      className="self-start"
      disabled={query.isFetchingNextPage}
      onClick={() => query.fetchNextPage()}
    >
      Show more
    </Button>
  )
}
