import type { Project, Service } from '../../api/schema'
import { Logs } from '../old-logs/Logs'
import { AppTargets } from './AppTargets'

export default function AppLogs({ app, project }: { app: Service; project: Project }) {
  return (
    <div className="flex flex-col gap-8">
      <Logs service={app} name={app.slug} />
      <AppTargets app={app} project={project} />
    </div>
  )
}
