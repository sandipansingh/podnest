import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/logs',
  title: 'Logs',
  nav: 'none',
  // The screen is still to come.
  Component: () => (
    <Screen title="Logs">
      <Planned />
    </Screen>
  ),
}
