import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'files',
  title: 'Files',
  order: 35,
  Component: lazy(() => import('./AppFiles')),
}
