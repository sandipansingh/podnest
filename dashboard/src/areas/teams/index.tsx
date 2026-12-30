import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/teams',
  title: 'Teams',
  nav: 'settings',
  order: 1,
  // The screen is still to come.
  Component: () => (
    <Screen title="Teams">
      <Planned />
    </Screen>
  ),
}
