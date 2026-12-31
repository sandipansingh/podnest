import { lazy } from 'react'
import type { Area } from '..'

/** The projects link to it. */
export const area: Area = {
  path: '/import',
  title: 'Import',
  nav: 'none',
  Component: lazy(() => import('./Import')),
  pages: [
    { path: '/import/podnest', Component: lazy(() => import('../copies/Import')) },
    { path: '/import/$importId', Component: lazy(() => import('./Result')) },
  ],
}
