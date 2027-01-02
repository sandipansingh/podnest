import { Plug } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/connections',
  title: 'Connections',
  nav: 'settings',
  needs: { right: 'connections.read', in: 'team' },
  group: 'This Podnest',
  icon: Plug,
  order: 5,
  Component: lazy(() => import('./Connections')),
}
