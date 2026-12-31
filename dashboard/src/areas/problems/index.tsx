import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/problems',
  title: 'Problems',
  nav: 'settings',
  order: 7,
  Component: lazy(() => import('./Problems')),
}
