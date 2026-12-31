import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/settings',
  title: 'Settings',
  nav: 'settings',
  order: 6,
  Component: lazy(() => import('./Settings')),
}
