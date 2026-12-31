import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'volumes',
  title: 'Volumes',
  order: 45,
  Component: lazy(() => import('./AppVolumes')),
}
