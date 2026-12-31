import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'rules',
  title: 'Site rules',
  order: 45,
  Component: lazy(() => import('./SiteRules')),
}
