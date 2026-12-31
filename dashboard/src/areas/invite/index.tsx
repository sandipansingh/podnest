import { lazy } from 'react'
import type { Area } from '..'

/** Where the link of an invite leads. */
export const area: Area = {
  path: '/invite',
  title: 'Join a team',
  nav: 'none',
  signedOut: true,
  Component: lazy(() => import('./Join')),
}
