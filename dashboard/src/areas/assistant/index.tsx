import { Bot } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/assistant',
  title: 'Assistant',
  nav: 'main',
  icon: Bot,
  order: 90,
  Component: lazy(() => import('./Assistant')),
}
