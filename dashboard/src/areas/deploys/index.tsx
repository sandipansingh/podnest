import type { Area } from '..'
import { Planned, Screen } from '../../ui'

export const area: Area = {
  path: '/deploys',
  title: 'Deploys',
  nav: 'main',
  order: 2,
  // The screen is still to come.
  Component: () => (
    <Screen title="Deploys">
      <Planned />
    </Screen>
  ),
}
