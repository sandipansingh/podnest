import type { Project, Service } from '../../api/schema'
import { DiskSpace } from '../disk/DiskSpace'
import { KeptVersions } from '../make-room/KeptVersions'
import { ServiceUsage } from './ServiceUsage'

export default function AppUsage({ app, project }: { app: Service; project: Project }) {
  return (
    // Room below, so that the notice with "Undo" never covers the last button.
    <div className="flex flex-col gap-4 pb-20">
      <ServiceUsage service={app} />
      <DiskSpace app={app} project={project} />
      <KeptVersions app={app} project={project} />
    </div>
  )
}
