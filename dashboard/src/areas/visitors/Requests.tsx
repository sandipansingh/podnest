import { useState } from 'react'
import { api } from '../../api/client'
import type { RequestEntry, Service } from '../../api/schema'
import { Button, Empty, Field, Load } from '../../ui'
import { Select } from '../../ui/fields'
import { clean } from '../logs/clean'
import { range, TIMES } from '../old-logs/pages'
import { Moment } from './Moment'

const PAGE = 50

/** The requests of an app, the newest first. */
export function Requests({ app, on }: { app: Service; on: boolean }) {
  const [status, setStatus] = useState('')
  const [path, setPath] = useState('')
  const [time, setTime] = useState({ choice: '', since: 0 })
  const [from, setFrom] = useState('')
  const [to, setTo] = useState('')
  const query = {
    limit: PAGE,
    ...(status && { status: Number(status) }),
    ...(path && { path }),
    ...range(time.choice || null, time.since, from, to),
  }
  const requests = api.useInfiniteQuery(
    'get',
    '/services/{id}/requests',
    { params: { path: { id: app.id }, query } },
    {
      pageParamName: 'after',
      initialPageParam: null,
      getNextPageParam: (last: { next?: string | null }) => last.next ?? undefined,
      // Someone who reads further down does not want the list to move.
      refetchInterval: ({ state }) => (on && state.data?.pages.length === 1 ? 5000 : false),
    },
  )
  return (
    <section className="flex flex-col gap-4">
      <h2 className="font-medium">Requests</h2>
      <div className="flex flex-wrap items-end gap-4">
        <Select label="Answer" value={status} onChange={(event) => setStatus(event.target.value)}>
          <option value="">All</option>
          <option value="2">Fine (200 to 299)</option>
          <option value="3">Led elsewhere (300 to 399)</option>
          <option value="4">Refused (400 to 499)</option>
          <option value="5">Error of the app (500 to 599)</option>
        </Select>
        <Field
          label="Path begins with"
          placeholder="/"
          value={path}
          onChange={(event) => setPath(event.target.value)}
        />
        <Select
          label="When"
          value={time.choice}
          onChange={(event) => setTime({ choice: event.target.value, since: Date.now() })}
        >
          <option value="">Any time</option>
          {TIMES.map(([value, text]) => (
            <option key={value} value={value}>
              {text}
            </option>
          ))}
        </Select>
        {time.choice === 'own' && (
          <div className="flex basis-full flex-wrap gap-2 motion-safe:animate-pop">
            <Moment label="From" value={from} usual="00:00" max={to} change={setFrom} />
            <Moment label="To" value={to} usual="23:59" min={from} change={setTo} />
          </div>
        )}
      </div>
      <Load query={requests}>
        {({ pages }) => {
          const items = pages.flatMap((page) => page.items)
          if (items.length === 0) return <Empty>No requests to show.</Empty>
          return (
            <>
              <List items={items} />
              {requests.hasNextPage && (
                <Button
                  look="plain"
                  className="self-start"
                  disabled={requests.isFetchingNextPage}
                  onClick={() => requests.fetchNextPage()}
                >
                  Show more
                </Button>
              )}
            </>
          )
        }}
      </Load>
    </section>
  )
}

function List({ items }: { items: RequestEntry[] }) {
  return (
    <div className="overflow-x-auto rounded-md border border-line bg-panel">
      <table className="w-full text-left">
        <thead className="text-muted">
          <tr>
            {['Time', 'Answer', 'Request', 'Took'].map((title) => (
              <th key={title} scope="col" className="px-3 py-1.5 font-normal">
                {title}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {items.map((item) => (
            <tr key={item.id} className="border-t border-line align-top">
              <td className="px-3 py-1.5 whitespace-nowrap text-muted">
                {new Date(item.at).toLocaleString(undefined, {
                  dateStyle: 'medium',
                  timeStyle: 'medium',
                })}
              </td>
              <td className={`px-3 py-1.5 ${item.status >= 500 ? 'text-failed' : ''}`}>
                {item.status}
              </td>
              <td className="px-3 py-1.5 font-mono wrap-anywhere">
                {clean(`${item.method} ${item.path}`)}
              </td>
              <td className="px-3 py-1.5 whitespace-nowrap text-muted">{item.duration_ms} ms</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}
