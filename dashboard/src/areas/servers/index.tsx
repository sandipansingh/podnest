import { Server } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/servers',
  title: 'Servers',
  nav: 'main',
  needs: { right: 'servers.read', in: 'team' },
  icon: Server,
  order: 5,
  Component: lazy(() => import('./Servers')),
  pages: [
    { path: '/servers/new', Component: lazy(() => import('./NewServer')) },
    { path: '/servers/order', Component: lazy(() => import('./OrderServer')) },
    { path: '/servers/alerts', Component: lazy(() => import('./Alerts')) },
    { path: '/servers/alert-places', Component: lazy(() => import('./AlertPlaces')) },
    { path: '/servers/$serverId', Component: lazy(() => import('./ServerPage')) },
    { path: '/servers/$serverId/$tab', Component: lazy(() => import('./ServerPage')) },
  ],
}
