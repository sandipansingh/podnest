import { CircleAlert, Hourglass } from 'lucide-react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { HeldVersion, Project, Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { useRefresh } from '../projects/data'
import { saysOf } from './words'

/** The newest version of an app, if it waits for its tests or did not pass them. */
export function Held({ app, project }: { app: Service; project: Project }) {
  const git = app.source?.kind === 'github' && Boolean(app.source.connection_id)
  const wait = api.useQuery(
    'get',
    '/services/{id}/deploy-wait',
    { params: { path: { id: app.id } } },
    { enabled: git, refetchInterval: ({ state }) => (state.data?.on ? 5_000 : false) },
  )
  if (!wait.data?.held) return null
  return <Version app={app} project={project} held={wait.data.held} />
}

function Version(props: { app: Service; project: Project; held: HeldVersion }) {
  const { app, project, held } = props
  const can = useCan()
  const refresh = useRefresh()
  const deploy = api.useMutation('post', '/services/{id}/deploys', { onSuccess: refresh })
  const { title, text } = saysOf(held)
  const waits = held.state === 'running' && Boolean(held.until)
  const Icon = waits ? Hourglass : CircleAlert
  return (
    <section
      aria-label="The version that is not deployed yet"
      className={`flex flex-col gap-3 rounded-lg border p-5 ${
        waits ? 'border-building/35 bg-building/6' : 'border-failed/35 bg-failed/6'
      }`}
    >
      <div className="flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
        <div className="min-w-0 flex-1 basis-80">
          <p className="flex items-center gap-2 font-medium">
            <Icon size={16} className={`shrink-0 ${waits ? 'text-building' : 'text-failed'}`} />
            {title}
          </p>
          <p className="wrap-anywhere">
            <code className="font-mono">{held.commit.slice(0, 7)}</code> {held.message}
          </p>
          <p className="text-muted wrap-anywhere">{text}</p>
        </div>
        {can('deploys.create', { ...app, team_id: project.team_id }) && (
          <Button
            look="go-soft"
            disabled={deploy.isPending}
            onClick={() =>
              deploy.mutate({ params: { path: { id: app.id } }, body: { commit_sha: held.commit } })
            }
          >
            Deploy it anyway
          </Button>
        )}
      </div>
      {held.tests.length > 0 && (
        <ul className="flex flex-wrap gap-x-4 gap-y-1">
          {held.tests.map(({ name, url }) => (
            <li key={`${name} ${url}`} className="wrap-anywhere">
              {url ? (
                <a href={url} target="_blank" rel="noreferrer" className="underline">
                  {name}
                </a>
              ) : (
                name
              )}
            </li>
          ))}
        </ul>
      )}
      <Problem error={deploy.error} />
    </section>
  )
}
