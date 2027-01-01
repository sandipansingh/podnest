import { ShieldAlert } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

const HoleWatch = lazy(() => import('./HoleWatch'))

export const area: Area = {
  path: '/security-holes',
  title: 'Security holes',
  nav: 'settings',
  group: 'This Podnest',
  icon: ShieldAlert,
  order: 61,
  Component: HoleWatch,
  // The messages about an app link here.
  pages: [{ path: '/security-holes/$serviceId', Component: HoleWatch }],
}
