import { lazy } from 'react'
import { isFile } from '../databases/data'
import type { DatabaseTab } from '../databases/tabs'

export const tab: DatabaseTab = {
  path: 'backups',
  title: 'Backups',
  order: 20,
  Component: lazy(async () => ({ default: (await import('./ServiceBackups')).DatabaseBackups })),
  // The server cannot copy a database that is only a file yet.
  fits: ({ database }) => !isFile(database.engine),
}
