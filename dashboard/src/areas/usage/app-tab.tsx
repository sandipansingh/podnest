import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'usage',
  title: 'Usage',
  order: 25,
  Component: lazy(() => import('./AppUsage')),
}
