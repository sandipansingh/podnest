import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/assistant',
  title: 'Assistant',
  nav: 'main',
  order: 90,
  Component: lazy(() => import('./Assistant')),
}
