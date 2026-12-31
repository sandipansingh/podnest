import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/connections',
  title: 'Connections',
  nav: 'settings',
  order: 5,
  Component: lazy(() => import('./Connections')),
}
