import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/databases',
  title: 'Databases',
  nav: 'main',
  order: 3,
  // The screen is still to come.
  Component: () => (
    <Screen title="Databases">
      <Planned />
    </Screen>
  ),
}
