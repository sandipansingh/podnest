import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/history',
  title: 'History',
  nav: 'settings',
  order: 4,
  Component: lazy(() => import('./History')),
}
