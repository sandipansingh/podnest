import { SlidersHorizontal } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/settings',
  // The menu it is in has the name Settings already.
  title: 'General',
  nav: 'settings',
  needs: { right: 'settings.read', in: 'team' },
  group: 'This Podnest',
  icon: SlidersHorizontal,
  order: 6,
  Component: lazy(() => import('./General')),
  pages: [
    { path: '/settings/domains', Component: lazy(() => import('./OwnDomains')) },
    { path: '/settings/sign-in', Component: lazy(() => import('./SignInProviders')) },
    { path: '/settings/disk', Component: lazy(() => import('../make-room/Disk')) },
    { path: '/settings/updates', Component: lazy(() => import('./Updates')) },
  ],
}
