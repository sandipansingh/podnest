import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/api-keys',
  title: 'API keys',
  nav: 'settings',
  order: 2,
  Component: lazy(() => import('./ApiKeys')),
}
