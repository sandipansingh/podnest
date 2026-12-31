import { Screen } from '../../ui'
import { DeployList } from './parts'

/** The deploys of every app this person can see. */
export default function Deploys() {
  return (
    <Screen title="Deploys">
      <DeployList />
    </Screen>
  )
}
