import { CircleCheck } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/approvals',
  title: 'Approvals',
  nav: 'settings',
  group: 'Team',
  icon: CircleCheck,
  order: 3,
  Component: lazy(() => import('./Approvals')),
  pages: [{ path: '/approvals/$planId', Component: lazy(() => import('./Approval')) }],
}
