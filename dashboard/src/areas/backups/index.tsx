import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/backups',
  title: 'Backups',
  nav: 'main',
  order: 4,
  Component: lazy(() => import('./Backups')),
  pages: [
    { path: '/backups/plans', Component: lazy(() => import('./Plans')) },
    { path: '/backups/stores', Component: lazy(() => import('./Stores')) },
  ],
}
