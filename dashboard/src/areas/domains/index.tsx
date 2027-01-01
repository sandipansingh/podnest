import { Globe } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/domains',
  title: 'Domains',
  nav: 'main',
  needs: { right: 'domains.read', in: 'project' },
  icon: Globe,
  order: 3,
  Component: lazy(() => import('./Domains')),
  pages: [{ path: '/domains/tunnel', Component: lazy(() => import('./TunnelScreen')) }],
}
