import { lazy } from 'react'

/** Found by the page of an app, which shows it as a tab. */
export const tab = {
  path: 'logs',
  title: 'Logs',
  order: 20,
  Component: lazy(() => import('./AppLogs')),
}
