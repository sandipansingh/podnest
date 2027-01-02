import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { client } from '../../api/client'
import type { CronOverview } from '../../api/schema'
import { Empty, Load, Screen } from '../../ui'
import { type Column, Table, Tools } from '../../ui/Table'
import { readAll } from '../projects/data'
import { find, soonest, stateOf, time, whereOf } from './cron'

/**
 * The scheduled jobs of every app and server that a person can see. All times are those of the
 * person, because jobs can have different time zones.
 */
export default function AllCrons() {
  const [text, setText] = useState('')
  const crons = useQuery({
    queryKey: ['get', '/crons', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/crons', { params: { query: { limit: 100, after } } })
        return data!
      }),
    // So that the next time and the last run move on.
    refetchInterval: 30_000,
  })
  return (
    <Screen title="Scheduled jobs" about="Commands that run at fixed times, the next one first.">
      <Load query={crons}>
        {(all) =>
          all.length === 0 ? (
            <Empty>
              There are no scheduled jobs yet. Open an app, and choose Scheduled jobs to add one.
            </Empty>
          ) : (
            <div className="flex flex-col gap-4">
              <Tools label="Find a job" text={text} find={setText} />
              <Table
                label="Scheduled jobs"
                rows={soonest(find(all, text))}
                id={({ job }) => job.id}
                empty="No job has this in its name, command or place."
                columns={COLUMNS}
              />
            </div>
          )
        }
      </Load>
    </Screen>
  )
}

const COLUMNS: Column<CronOverview>[] = [
  { title: 'Name', cell: (one) => <Name one={one} /> },
  {
    title: 'Where',
    wideOnly: true,
    cell: (one) => <span className="text-muted wrap-anywhere">{whereOf(one)}</span>,
  },
  {
    title: 'Next',
    cell: ({ job }) =>
      job.next_at == null ? (
        <span className="text-muted">Switched off</span>
      ) : (
        <time dateTime={new Date(job.next_at).toISOString()}>{time(job.next_at)}</time>
      ),
  },
  {
    title: 'Last run',
    cell: ({ last_run }) => <LastRun run={last_run} />,
  },
]

/** Leads to the page where the job can be changed. A database has none. */
function Name({ one: { job, service, server } }: { one: CronOverview }) {
  const look = 'hover:underline'
  if (server) {
    return (
      <Link
        to="/servers/$serverId/$tab"
        params={{ serverId: server.id, tab: 'scheduled-jobs' }}
        className={look}
      >
        {job.name}
      </Link>
    )
  }
  if (!service || service.kind === 'database') return job.name
  return (
    <Link
      to="/projects/$projectId/apps/$serviceId/$tab"
      params={{ projectId: service.project_id, serviceId: service.id, tab: 'scheduled-jobs' }}
      className={look}
    >
      {job.name}
    </Link>
  )
}

function LastRun({ run }: { run: CronOverview['last_run'] }) {
  if (!run) return <span className="text-muted">None</span>
  const { word, look } = stateOf(run)
  return (
    <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
      <span className={`rounded-sm px-2 py-0.5 ${look}`}>{word}</span>
      <time dateTime={new Date(run.due_at).toISOString()} className="text-muted max-md:hidden">
        {time(run.due_at)}
      </time>
    </span>
  )
}
