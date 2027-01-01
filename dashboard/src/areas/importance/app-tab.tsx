import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'low-memory',
  title: 'Low memory',
  order: 49,
  Component: lazy(() => import('./Importance')),
}
