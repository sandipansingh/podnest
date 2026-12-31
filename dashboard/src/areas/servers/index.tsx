import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/servers',
  title: 'Servers',
  nav: 'main',
  order: 5,
  // The screen is still to come.
  Component: () => (
    <Screen title="Servers">
      <Planned />
    </Screen>
  ),
}
