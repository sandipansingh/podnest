import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'deploys',
  title: 'Deploys',
  order: 10,
  Component: lazy(() => import('./AppDeploys')),
}
