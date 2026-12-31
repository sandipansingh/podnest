import type { Project, Service } from '../../api/schema'
import { AppTargets } from './AppTargets'
import { LiveLog } from './LiveLog'

export default function AppLogs({ app, project }: { app: Service; project: Project }) {
  return (
    <div className="flex flex-col gap-8">
      <LiveLog of={{ service: app.id }} name={app.slug} />
      <AppTargets app={app} project={project} />
    </div>
  )
}
