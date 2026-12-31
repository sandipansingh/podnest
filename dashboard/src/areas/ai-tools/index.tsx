import { Sparkles } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/ai-tools',
  title: 'AI tools',
  nav: 'settings',
  icon: Sparkles,
  group: 'This Podnest',
  order: 2,
  Component: lazy(() => import('./AiTools')),
}
