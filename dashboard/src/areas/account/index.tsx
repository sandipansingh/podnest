import { CircleUser } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/account',
  title: 'Your account',
  nav: 'settings',
  group: 'You',
  icon: CircleUser,
  order: 0,
  Component: lazy(() => import('./Account')),
}
