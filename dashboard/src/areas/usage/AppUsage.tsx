import { Link } from '@tanstack/react-router'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Load, Panel } from '../../ui'
import { cores, megabytes, rowsOf } from './usage'

type Limits = { memory_mb?: number; cpu_milli?: number | null }

/** What an app uses, next to what it may use. Engine measures it once a minute. */
export default function AppUsage({ app }: { app: Service; project: Project }) {
  const usage = api.useQuery(
    'get',
    '/services/{id}/usage',
    { params: { path: { id: app.id }, query: { limit: 60 } } },
    { refetchInterval: 60_000 },
  )
  const { memory_mb, cpu_milli } = app.settings as Limits
  const limits: Record<string, string> = {
    CPU: cpu_milli ? cores(cpu_milli) : 'None',
    Memory: memory_mb ? megabytes(memory_mb) : 'None',
  }
  return (
    <Load query={usage}>
      {({ items }) => {
        const [newest] = items
        const oldest = items.at(-1)
        if (!newest || !oldest) {
          return (
            <Panel>
              <p className="text-muted">
                Nothing was measured yet. This only happens while{' '}
                <Link to="/servers/alerts" className="underline">
                  site checks and usage
                </Link>{' '}
                are switched on.
              </p>
            </Panel>
          )
        }
        return (
          <Panel>
            <div className="flex flex-col gap-4">
              <table className="w-full max-w-lg text-left">
                <thead className="text-muted">
                  <tr>
                    {['What', 'Last', 'Highest', 'Limit'].map((title) => (
                      <th key={title} scope="col" className="py-1 font-normal">
                        {title}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {rowsOf(items).map(({ name, last, highest }) => (
                    <tr key={name}>
                      <th scope="row" className="py-1 font-normal text-muted">
                        {name}
                      </th>
                      <td className="py-1">{last}</td>
                      <td className="py-1">{highest}</td>
                      <td className="py-1">{limits[name]}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              <p className="text-muted">
                Last measured {new Date(newest.at).toLocaleString()}. The highest is since{' '}
                {new Date(oldest.at).toLocaleString()}. You can change the limits in the settings of
                the app.
              </p>
            </div>
          </Panel>
        )
      }}
    </Load>
  )
}
