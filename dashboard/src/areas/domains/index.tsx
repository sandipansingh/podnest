import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/domains',
  title: 'Domains',
  nav: 'none',
  // The screen is still to come.
  Component: () => (
    <Screen title="Domains">
      <Planned />
    </Screen>
  ),
}
