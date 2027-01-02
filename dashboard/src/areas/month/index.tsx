import { CalendarRange } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

const Month = lazy(() => import('./Month'))

export const area: Area = {
  path: '/month',
  title: 'Month on one page',
  nav: 'settings',
  group: 'Team',
  icon: CalendarRange,
  order: 10,
  Component: Month,
  pages: [{ path: '/month/$projectId', Component: Month }],
}
