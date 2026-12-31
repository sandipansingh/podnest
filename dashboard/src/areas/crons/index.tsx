import { Clock } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/server-jobs',
  title: 'Server jobs',
  nav: 'settings',
  group: 'This Podnest',
  icon: Clock,
  order: 61,
  Component: lazy(() => import('./Servers')),
  pages: [{ path: '/server-jobs/$serverId', Component: lazy(() => import('./ServerCrons')) }],
}
