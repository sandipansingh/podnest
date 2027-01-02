import { ShieldCheck } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/at-risk',
  title: 'What you would lose',
  // It is a tab of the backups.
  nav: 'none',
  icon: ShieldCheck,
  Component: lazy(() => import('./AtRisk')),
}
