import { CirclePlay } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/ci-runners',
  title: 'GitHub runners',
  nav: 'settings',
  group: 'This Podnest',
  icon: CirclePlay,
  order: 65,
  Component: lazy(() => import('./Runners')),
}
