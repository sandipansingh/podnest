import { lazy } from 'react'
import type { Area } from '..'

const PublicStatus = lazy(() => import('./PublicStatus'))

/** What everyone on the internet sees. `status-pages` is where a team sets it up. */
export const area: Area = {
  path: '/status',
  title: 'Status',
  nav: 'none',
  signedOut: true,
  Component: PublicStatus,
  pages: [{ path: '/status/$pageId', Component: PublicStatus }],
}
