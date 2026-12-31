import type { ReactNode } from 'react'
import { Panel, Screen } from '../../ui'
import { Steps } from '../../ui/Window'

/** The same two steps on every page of the way, so that people see where they are. */
export function Way(props: { make: ReactNode; choose: ReactNode }) {
  return (
    <Screen title="Connect GitHub" about="So that Podnest can read your repositories and deploy.">
      <div className="max-w-2xl">
        <Panel>
          <Steps
            steps={[
              { title: 'Make the app on GitHub', children: props.make },
              { title: 'Choose the repositories', children: props.choose },
            ]}
          />
        </Panel>
      </div>
    </Screen>
  )
}
