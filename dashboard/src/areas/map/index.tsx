import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/map',
  title: 'Map',
  nav: 'none',
  // The screen is still to come.
  Component: () => (
    <Screen title="Map">
      <Planned />
    </Screen>
  ),
}
