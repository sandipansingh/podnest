import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/projects',
  title: 'Projects',
  nav: 'main',
  order: 1,
  Component: lazy(() => import('./Projects')),
}
