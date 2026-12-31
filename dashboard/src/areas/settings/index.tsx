import { SlidersHorizontal } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/settings',
  title: 'Settings',
  nav: 'settings',
  group: 'This Podnest',
  icon: SlidersHorizontal,
  order: 6,
  Component: lazy(() => import('./Settings')),
}
