import { CalendarClock } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/domain-registrations',
  title: 'Domain registrations',
  nav: 'settings',
  group: 'Team',
  icon: CalendarClock,
  order: 8,
  Component: lazy(() => import('./DomainEnds')),
}
