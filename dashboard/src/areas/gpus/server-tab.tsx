import { Gpu } from 'lucide-react'
import { lazy } from 'react'
import type { ServerTab } from '../servers/tabs'

export const tab: ServerTab = {
  path: 'graphics-cards',
  title: 'Graphics cards',
  icon: Gpu,
  // Beside the settings, after Safety: most servers have no card.
  order: 90,
  Component: lazy(() => import('./CardsOfServer')),
}
