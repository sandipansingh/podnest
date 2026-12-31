import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'sleep',
  title: 'Sleep',
  order: 48,
  Component: lazy(() => import('./AppSleep')),
}
