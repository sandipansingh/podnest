import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'previews',
  title: 'Previews',
  order: 42,
  Component: lazy(() => import('./AppPreviews')),
}
