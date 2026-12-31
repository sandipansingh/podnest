import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'scheduled-jobs',
  title: 'Scheduled jobs',
  order: 45,
  Component: lazy(() => import('./AppCrons')),
}
