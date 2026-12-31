import { lazy } from 'react'
import type { ProjectTab } from '../projects/tabs'

export const tab: ProjectTab = {
  path: 'map',
  title: 'Map',
  order: 20,
  Component: lazy(() => import('./ProjectMap')),
}
