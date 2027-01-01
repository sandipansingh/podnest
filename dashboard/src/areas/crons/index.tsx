import { Clock } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/scheduled-jobs',
  title: 'Scheduled jobs',
  nav: 'settings',
  group: 'Team',
  icon: Clock,
  order: 5,
  Component: lazy(() => import('./AllCrons')),
}
