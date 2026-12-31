import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'servers',
  title: 'Servers',
  order: 46,
  Component: lazy(() => import('./AppServers')),
}
