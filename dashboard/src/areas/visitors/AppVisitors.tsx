import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { NameCount, Project, RequestLogs, Service, Visitors } from '../../api/schema'
import { Button, Empty, Load, Panel, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { clean } from '../logs/clean'
import { countryName, dayName, number, totals } from './numbers'
import { Requests } from './Requests'
import { LeftOut } from './LeftOut'

/** Who visited an app, and every request, inside the app's page. */
export default function AppVisitors({ app, project }: { app: Service; project: Project }) {
  const logs = api.useQuery('get', '/services/{id}/request-logs', {
    params: { path: { id: app.id } },
  })
  const can = useCan()
  const mayChange = can('services.update', {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  })
  return (
    <Load query={logs}>
      {(state) => (
        <div className="flex flex-col gap-8">
          <Switch app={app} state={state} mayChange={mayChange} />
          <VisitorNumbers app={app} on={state.on} />
          {state.on && mayChange && <LeftOut app={app} skips={state.skips} />}
          <Requests app={app} on={state.on} />
        </div>
      )}
    </Load>
  )
}

function Switch(props: { app: Service; state: RequestLogs; mayChange: boolean }) {
  const { app, state, mayChange } = props
  const refresh = useRefresh()
  const change = api.useMutation('put', '/services/{id}/request-logs', {
    onSuccess: async (answer) => {
      const now = state.on ? 'off' : 'on'
      offerUndo(`The request log of ${app.name} was switched ${now}.`, answer)
      await refresh()
    },
  })
  return (
    <Panel>
      <div className="flex flex-col items-start gap-3">
        <p className="font-medium">Request log is {state.on ? 'on' : 'off'}</p>
        <p className="text-muted">
          Counts visitors and keeps a list of requests on your server. It sets no cookies and adds
          nothing to your site. Visitor addresses are cut short before anything is written down.
          What comes after the ? in an address is never kept.
        </p>
        <p className="text-muted">
          Requests stay for {state.keep_days} days, at most {number(state.keep_requests)} of them.
          Visitor numbers stay for {state.keep_visitors_days} days.
        </p>
        <p className="text-muted">
          The web server writes the same lines to its own log, also cut short. That log holds 30 MB,
          so on a quiet server the lines can stay there for months, even after you switch this off.
        </p>
        {mayChange && (
          <Button
            look={state.on ? 'warn-soft' : 'go'}
            disabled={change.isPending}
            onClick={() =>
              change.mutate({ params: { path: { id: app.id } }, body: { on: !state.on } })
            }
          >
            Switch {state.on ? 'off' : 'on'}
          </Button>
        )}
        <Problem error={change.error} />
      </div>
    </Panel>
  )
}

function VisitorNumbers({ app, on }: { app: Service; on: boolean }) {
  const [days, setDays] = useState(30)
  const visitors = api.useQuery(
    'get',
    '/services/{id}/visitors',
    { params: { path: { id: app.id }, query: { days } } },
    { refetchInterval: on ? 30_000 : false },
  )
  return (
    <section className="flex flex-col gap-4">
      <div className="flex flex-wrap items-end justify-between gap-4">
        <h2 className="font-medium">Visitors</h2>
        <Select label="Time" value={days} onChange={(event) => setDays(Number(event.target.value))}>
          <option value={7}>7 days</option>
          <option value={30}>30 days</option>
          <option value={90}>90 days</option>
        </Select>
      </div>
      <Load query={visitors}>{(data) => <Numbers data={data} on={on} />}</Load>
    </section>
  )
}

function Numbers({ data, on }: { data: Visitors; on: boolean }) {
  const all = totals(data.days)
  if (all.requests === 0) {
    return <Empty>{on ? 'No requests yet.' : 'Nothing was counted, because the log is off.'}</Empty>
  }
  const lists: [string, NameCount[]][] = [
    ['Pages', data.pages],
    ['Came from', data.referrers],
    ['Browsers', data.browsers],
    ['Countries', data.countries.map(({ name, views }) => ({ name: countryName(name), views }))],
  ]
  return (
    <>
      <dl className="grid grid-cols-2 gap-4 rounded-md border border-line bg-panel p-4 sm:grid-cols-4">
        <Total name="Visitors a day" count={all.visitorsADay} />
        <Total name="Page views" count={all.views} />
        <Total name="Requests" count={all.requests} />
        <Total name="Errors of the app" count={all.errors} />
      </dl>
      <div className="grid gap-6 sm:grid-cols-2">
        {lists
          .filter(([, names]) => names.length > 0)
          .map(([title, names]) => (
            <Names key={title} title={title} names={names} />
          ))}
      </div>
      <details>
        <summary className="cursor-pointer">Each day</summary>
        <div className="overflow-x-auto">
          <table className="mt-2 w-full text-left">
            <thead className="text-muted">
              <tr>
                {['Day (UTC)', 'Visitors', 'Page views', 'Requests', 'Errors'].map((title) => (
                  <th key={title} scope="col" className="py-1 pr-4 font-normal">
                    {title}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {data.days.toReversed().map((day) => (
                <tr key={day.at} className="border-t border-line">
                  <th scope="row" className="py-1 pr-4 font-normal whitespace-nowrap">
                    {dayName(day.at)}
                  </th>
                  <td className="pr-4">{number(day.visitors)}</td>
                  <td className="pr-4">{number(day.views)}</td>
                  <td className="pr-4">{number(day.requests)}</td>
                  <td>{number(day.errors)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
    </>
  )
}

function Total({ name, count }: { name: string; count: number }) {
  return (
    <div>
      <dt className="text-muted">{name}</dt>
      <dd className="text-xl font-medium">{number(count)}</dd>
    </div>
  )
}

function Names({ title, names }: { title: string; names: NameCount[] }) {
  return (
    <section className="flex min-w-0 flex-col gap-2">
      <h3 className="font-medium">{title}</h3>
      <ul className="divide-y divide-line rounded-md border border-line bg-panel">
        {names.map(({ name, views }) => (
          <li key={name} className="flex justify-between gap-4 px-3 py-1.5">
            <span className="min-w-0 wrap-anywhere">
              {name === '*' ? 'All others' : clean(name)}
            </span>
            <span className="text-muted">{number(views)}</span>
          </li>
        ))}
      </ul>
    </section>
  )
}
