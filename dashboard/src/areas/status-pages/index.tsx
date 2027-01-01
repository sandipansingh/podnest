import { Radio } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

/** Where a team sets up its public status pages. `status` is what visitors see. */
export const area: Area = {
  path: '/status-pages',
  title: 'Status pages',
  nav: 'settings',
  needs: { right: 'services.read', in: 'team' },
  group: 'Team',
  icon: Radio,
  order: 7,
  Component: lazy(() => import('./StatusPages')),
  pages: [{ path: '/status-pages/$pageId', Component: lazy(() => import('./StatusPage')) }],
}
