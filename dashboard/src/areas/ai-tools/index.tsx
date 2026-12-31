import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/ai-tools',
  title: 'AI tools',
  nav: 'settings',
  order: 2,
  Component: lazy(() => import('./AiTools')),
}
