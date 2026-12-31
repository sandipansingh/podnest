import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'self-repair',
  title: 'Self-repair',
  order: 49,
  Component: lazy(() => import('./SelfHeal')),
}
