import { KeyRound } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/api-keys',
  title: 'API keys',
  nav: 'settings',
  group: 'Team',
  icon: KeyRound,
  order: 2,
  Component: lazy(() => import('./ApiKeys')),
}
