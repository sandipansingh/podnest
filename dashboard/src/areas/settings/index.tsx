import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/settings',
  title: 'Settings',
  nav: 'settings',
  order: 2,
  // The screen is still to come.
  Component: () => (
    <Screen title="Settings">
      <Planned />
    </Screen>
  ),
}
