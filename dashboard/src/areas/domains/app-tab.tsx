import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'domains',
  title: 'Domains',
  order: 40,
  Component: lazy(() => import('./AppDomains')),
}
