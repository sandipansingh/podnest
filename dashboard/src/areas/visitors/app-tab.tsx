import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'visitors',
  title: 'Visitors',
  order: 25,
  Component: lazy(() => import('./AppVisitors')),
}
