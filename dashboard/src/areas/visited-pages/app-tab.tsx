import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'page-check',
  title: 'Page check',
  order: 49,
  Component: lazy(() => import('./PageCheck')),
}
