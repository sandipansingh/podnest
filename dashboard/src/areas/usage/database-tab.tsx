import type { DatabaseTab } from '../databases/tabs'
import { ServiceUsage } from './ServiceUsage'

export const tab: DatabaseTab = {
  path: 'usage',
  title: 'Usage',
  order: 25,
  Component: ({ database }) => <ServiceUsage service={database} />,
  // A file has no container that could be measured.
  fits: ({ database }) => !database.is_file,
}
