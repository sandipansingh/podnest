import { Tag } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/tags',
  title: 'Tags',
  nav: 'settings',
  needs: { right: 'tags.read', in: 'team' },
  group: 'Team',
  icon: Tag,
  order: 6,
  Component: lazy(() => import('./Tags')),
}
