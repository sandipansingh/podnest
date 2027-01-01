import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Logs } from '../old-logs/Logs'
import { AppTargets } from './AppTargets'

export default function AppLogs({ app, project }: { app: Service; project: Project }) {
  const params = { path: { id: app.id } }
  const now = api.useQuery(
    'get',
    '/services/{id}/copies-now',
    { params },
    { refetchInterval: 15_000 },
  )
  return (
    <div className="flex flex-col gap-8">
      <Logs service={app} name={app.slug} copies={now.data?.copies ?? 1} />
      <AppTargets app={app} project={project} />
    </div>
  )
}
