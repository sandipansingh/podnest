import { lazy } from 'react'
import type { DatabaseTab } from '../databases/tabs'

/** Found by the page of a database, which shows it as a tab. */
export const tab: DatabaseTab = {
  path: 'logs',
  title: 'Logs',
  order: 40,
  Component: lazy(() => import('./DatabaseLogs')),
  // A database that is only a file has no program that writes a log.
  fits: ({ database }) => !database.is_file,
}
