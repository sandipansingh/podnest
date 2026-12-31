import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/connect',
  title: 'Connect GitHub',
  nav: 'none',
  Component: lazy(() => import('./Start')),
  // GitHub sends people back here, and `web` tells GitHub this address.
  pages: [{ path: '/connect/github', Component: lazy(() => import('./Return')) }],
}
