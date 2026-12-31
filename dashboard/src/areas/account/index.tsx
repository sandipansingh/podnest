import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/account',
  title: 'Your account',
  nav: 'settings',
  order: 0,
  Component: lazy(() => import('./Account')),
}
