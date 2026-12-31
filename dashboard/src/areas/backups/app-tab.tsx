import { lazy } from 'react'
import type { AppTab } from '../projects/tabs'

export const tab: AppTab = {
  path: 'backups',
  title: 'Backups',
  order: 46,
  Component: lazy(async () => ({ default: (await import('./ServiceBackups')).AppBackups })),
}
