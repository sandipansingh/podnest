import { Scale } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/room-to-save',
  title: 'Room to save',
  nav: 'settings',
  group: 'Team',
  icon: Scale,
  order: 9,
  Component: lazy(() => import('./RoomToSave')),
}
