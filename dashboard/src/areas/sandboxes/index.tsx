import { FlaskConical } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/sandboxes',
  title: 'Sandboxes',
  nav: 'settings',
  needs: { right: 'sandboxes.read', in: 'team' },
  group: 'This Podnest',
  icon: FlaskConical,
  order: 66,
  Component: lazy(() => import('./Sandboxes')),
  pages: [{ path: '/sandboxes/$sandboxId', Component: lazy(() => import('./Sandbox')) }],
}
