import { CirclePlay } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/ci-runners',
  title: 'GitHub runners',
  nav: 'settings',
  needs: { right: 'ci_runners.update', in: 'team' },
  group: 'This Podnest',
  icon: CirclePlay,
  order: 65,
  Component: lazy(() => import('./Runners')),
}
