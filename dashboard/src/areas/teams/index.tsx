import { lazy } from 'react'
import type { Area } from '..'

const TeamPage = lazy(() => import('./TeamPage'))

export const area: Area = {
  path: '/teams',
  title: 'Teams',
  nav: 'settings',
  order: 1,
  Component: lazy(() => import('./Teams')),
  pages: [
    { path: '/teams/$teamId', Component: TeamPage },
    { path: '/teams/$teamId/$tab', Component: TeamPage },
  ],
}
