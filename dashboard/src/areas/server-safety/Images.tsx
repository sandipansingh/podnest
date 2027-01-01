import { api } from '../../api/client'
import type { components } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { useRefresh } from '../projects/data'
import { Part, time } from './Part'

type App = components['schemas']['ScannedApp']

/** Known holes in the images of the apps on a server. */
export function Images({ serverId }: { serverId: string }) {
  const params = { path: { id: serverId } }
  const refresh = useRefresh()
  const images = api.useQuery(
    'get',
    '/servers/{id}/safety/images',
    { params },
    { refetchInterval: ({ state }) => (state.data?.working ? 2_000 : false) },
  )
  const scan = api.useMutation('post', '/servers/{id}/safety/images/scan', { onSuccess: refresh })
  return (
    <Part title="Images of apps">
      <p className="text-muted">
        Podnest compares the programs in the images of running apps with a list of known holes.
        Nothing about your apps leaves the server. A scan needs 5 GB of free disk while it runs.
        Java libraries are not checked.
      </p>
      <Load query={images}>
        {({ report, working, problem }) => (
          <>
            <div className="flex flex-wrap items-center gap-3">
              <Button
                look="plain"
                disabled={working || scan.isPending}
                onClick={() => scan.mutate({ params })}
              >
                Scan now
              </Button>
              <output className="text-muted">
                {working
                  ? 'Scanning…'
                  : report
                    ? `Last scan: ${time(report.at)}`
                    : 'Never scanned.'}
              </output>
            </div>
            <Problem error={scan.error ?? (problem ? new Error(problem) : undefined)} />
            {report?.apps.length === 0 && <p>No app was running on this server.</p>}
            {report?.apps.map((app) => (
              <Scanned key={app.service_id} app={app} />
            ))}
          </>
        )}
      </Load>
    </Part>
  )
}

function Scanned({ app }: { app: App }) {
  return (
    <section aria-label={app.name} className="flex flex-col gap-1 border-t border-line pt-3">
      <h3 className="font-medium wrap-anywhere">{app.name}</h3>
      <p>{sumUp(app)}</p>
      {app.worst.length > 0 && (
        <details>
          <summary className="cursor-pointer">Show the worst</summary>
          <ul className="mt-2 text-muted">
            {app.worst.map((hole) => (
              <li key={`${hole.id} ${hole.program} ${hole.version}`} className="wrap-anywhere">
                {hole.severity}: {hole.program} {hole.version}, {hole.id},{' '}
                {hole.fixed_in ? `closed in ${hole.fixed_in}` : 'no fix yet'}
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  )
}

export function sumUp(app: App) {
  if (app.problem) return app.problem
  if (!app.known) return 'The scanner knows none of the programs in this image, so it cannot tell.'
  const all = app.critical + app.high + app.medium + app.other
  if (all === 0) return 'No known holes.'
  const fix =
    app.fixable === 0
      ? 'No newer version closes any of them yet.'
      : `A newer version closes ${app.fixable} of ${all}.`
  return `${app.critical} critical, ${app.high} high, ${app.medium} medium, ${app.other} other. ${fix}`
}
