import { useState } from 'react'
import { api } from '../../api/client'
import { Button, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { Part } from './Part'

const NAME = 'images.block_risky'

/** Whether a new version with a critical hole may start. */
export function BlockDeploys() {
  const refresh = useRefresh()
  const [asking, ask] = useState(false)
  const settings = api.useQuery('get', '/settings')
  const change = api.useMutation('patch', '/settings', {
    onSuccess: async (answer) => {
      ask(false)
      offerUndo('The check of new versions was changed.', answer)
      await refresh()
    },
  })
  return (
    <Part title="Check new versions">
      <p className="text-muted">
        Before a new version of an app starts, Podnest can look for known holes in its image. It
        refuses the version if a critical one is closed in a newer version of the program. The old
        version stays live. Java libraries are not checked.
      </p>
      <Problem error={change.error} />
      <Load query={settings}>
        {({ values }) => {
          const on = values[NAME] === true
          const set = () => change.mutate({ body: { values: { [NAME]: !on } } })
          return (
            <div className="flex flex-wrap items-center gap-3">
              <Button
                look={on ? 'warn-soft' : 'go-soft'}
                disabled={change.isPending}
                onClick={() => (on ? set() : ask(true))}
              >
                {on ? 'Switch off' : 'Switch on'}
              </Button>
              <output className="text-muted">{on ? 'On for all apps.' : 'Off.'}</output>
              {asking && (
                <Confirm
                  look="go"
                  title="Check every new version?"
                  action="Switch it on"
                  pending={change.isPending}
                  error={change.error}
                  onConfirm={set}
                  close={() => ask(false)}
                >
                  <p>
                    It is for the apps of all teams. Each server keeps the scanner and its list,
                    about 2.5 GB of disk. After you switch this off, the next scan of a server
                    removes them.
                  </p>
                </Confirm>
              )}
            </div>
          )
        }}
      </Load>
    </Part>
  )
}
