import { TriangleAlert } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/problems',
  title: 'Problems',
  nav: 'settings',
  needs: { right: 'system.read', in: 'team' },
  icon: TriangleAlert,
  group: 'This Podnest',
  order: 7,
  Component: lazy(() => import('./Problems')),
}
