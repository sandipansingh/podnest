import { lazy } from 'react'
import type { ProjectTab } from '../projects/tabs'

export const tab: ProjectTab = {
  path: 'compare',
  title: 'Compare',
  order: 40,
  fits: (environments) => environments.filter(({ kind }) => kind !== 'preview').length > 1,
  Component: lazy(() => import('./Compare')),
}
