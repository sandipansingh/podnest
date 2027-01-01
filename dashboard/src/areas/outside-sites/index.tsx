import { Waypoints } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

/** Domains for programs that Podnest does not run, for the Owners of the install. */
export const area: Area = {
  path: '/outside-sites',
  title: 'Other programs',
  nav: 'settings',
  group: 'This Podnest',
  icon: Waypoints,
  order: 7,
  Component: lazy(() => import('./OutsideSites')),
}
