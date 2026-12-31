import type { Project, Service } from '../../api/schema'
import { DiskSpace } from '../disk/DiskSpace'
import { ServiceUsage } from './ServiceUsage'

export default function AppUsage({ app, project }: { app: Service; project: Project }) {
  return (
    <div className="flex flex-col gap-4">
      <ServiceUsage service={app} />
      <DiskSpace app={app} project={project} />
    </div>
  )
}
