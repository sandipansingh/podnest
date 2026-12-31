import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'timeline',
  title: 'Timeline',
  order: 15,
  Component: lazy(() => import('./AppTimeline')),
}
