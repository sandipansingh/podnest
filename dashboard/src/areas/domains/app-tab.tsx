import { lazy } from 'react'
import type { Tab } from '../projects/tabs'

export const tab: Tab<'app'> = {
  path: 'domains',
  title: 'Domains',
  order: 40,
  Component: lazy(() => import('./AppDomains')),
}
