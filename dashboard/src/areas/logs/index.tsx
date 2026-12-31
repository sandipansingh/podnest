import { lazy } from 'react'
import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/logs',
  title: 'Log targets',
  nav: 'settings',
  order: 3,
  // Nothing sends logs to other places yet.
  Component: () => (
    <Screen title="Log targets">
      <Planned />
    </Screen>
  ),
  pages: [{ path: '/logs/$serviceId', Component: lazy(() => import('./AppLogsPage')) }],
}
