import { Clock } from 'lucide-react'
import { lazy } from 'react'
import type { ServerTab } from '../servers/tabs'

export const tab: ServerTab = {
  path: 'scheduled-jobs',
  title: 'Scheduled jobs',
  icon: Clock,
  order: 30,
  shown: (can) => can('servers.run'),
  Component: lazy(() => import('./ServerCrons')),
}
