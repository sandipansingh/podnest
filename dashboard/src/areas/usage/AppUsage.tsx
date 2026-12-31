import type { Service } from '../../api/schema'
import { ServiceUsage } from './ServiceUsage'

export default function AppUsage({ app }: { app: Service }) {
  return <ServiceUsage service={app} />
}
