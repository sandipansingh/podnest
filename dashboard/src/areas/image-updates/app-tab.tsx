import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'updates',
  title: 'Updates',
  order: 47,
  fits: ({ source }) => source?.kind === 'image',
  Component: lazy(() => import('./Updates')),
}
