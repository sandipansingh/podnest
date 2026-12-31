import { Link } from '@tanstack/react-router'
import { api } from '../../api/client'
import { Load, Panel } from '../../ui'
import { rowsOf } from './usage'

/** What a server uses. Engine measures it once a minute, if that is switched on. */
export function Usage({ id }: { id: string }) {
  const usage = api.useQuery(
    'get',
    '/servers/{id}/usage',
    { params: { path: { id } } },
    { refetchInterval: 60_000 },
  )
  return (
    <section aria-labelledby="usage">
      <Panel>
        <h2 id="usage" className="font-medium">
          Usage
        </h2>
        <Load query={usage}>
          {({ items }) => {
            const [newest] = items
            const oldest = items.at(-1)
            if (!newest || !oldest) {
              return (
                <p className="text-muted">
                  Nothing was measured yet. This only happens while{' '}
                  <Link to="/servers/alerts" className="underline">
                    site checks and usage
                  </Link>{' '}
                  are switched on.
                </p>
              )
            }
            return (
              <>
                <table className="w-full max-w-md text-left">
                  <thead className="text-muted">
                    <tr>
                      <th className="py-1 font-normal">What</th>
                      <th className="py-1 font-normal">Last</th>
                      <th className="py-1 font-normal">Highest</th>
                    </tr>
                  </thead>
                  <tbody>
                    {rowsOf(items).map(({ name, last, highest }) => (
                      <tr key={name}>
                        <th className="py-1 font-normal text-muted">{name}</th>
                        <td className="py-1">{last}</td>
                        <td className="py-1">{highest}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                <p className="text-muted">
                  Last measured {new Date(newest.at).toLocaleString()}. The highest is since{' '}
                  {new Date(oldest.at).toLocaleString()}.
                </p>
              </>
            )
          }}
        </Load>
      </Panel>
    </section>
  )
}
