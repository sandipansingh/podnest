import { Container } from 'lucide-react'
import { lazy } from 'react'
import type { ServerTab } from '../servers/tabs'

export const tab: ServerTab = {
  path: 'containers',
  title: 'Containers',
  icon: Container,
  order: 10,
  Component: lazy(() => import('./OnServer')),
}
