import { History as HistoryIcon } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/history',
  title: 'History',
  nav: 'settings',
  group: 'Team',
  icon: HistoryIcon,
  order: 4,
  Component: lazy(() => import('./History')),
}
