import { SquareTerminal } from 'lucide-react'
import { lazy } from 'react'
import type { ServerTab } from '../servers/tabs'

export const tab: ServerTab = {
  path: 'terminal',
  title: 'Terminal',
  icon: SquareTerminal,
  order: 50,
  // On Podnest's own server it reaches everything Podnest holds.
  shown: (can, server) => can(server.kind === 'local' ? '*' : 'servers.run'),
  Component: lazy(() => import('./ServerTerminal')),
}
