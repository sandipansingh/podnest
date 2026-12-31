import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'terminal',
  title: 'Terminal',
  order: 45,
  Component: lazy(() => import('./AppTerminal')),
}
