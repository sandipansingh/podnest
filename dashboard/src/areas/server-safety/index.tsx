import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/server-safety',
  title: 'Server safety',
  nav: 'settings',
  order: 60,
  Component: lazy(() => import('./Servers')),
  pages: [{ path: '/server-safety/$serverId', Component: lazy(() => import('./ServerSafety')) }],
}
