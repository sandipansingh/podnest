import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'public-secrets',
  title: 'Public secrets',
  order: 50,
  Component: lazy(() => import('./PublicSecrets')),
}
