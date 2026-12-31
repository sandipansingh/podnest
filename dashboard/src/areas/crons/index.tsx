import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/server-jobs/$serverId',
  title: 'Scheduled jobs of a server',
  nav: 'none',
  Component: lazy(() => import('./ServerCrons')),
}
