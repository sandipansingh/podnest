import { SquareTerminal } from 'lucide-react'
import { lazy, Suspense, useState } from 'react'
import { api, codeOf } from '../../api/client'
import type { ServerDetails } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Confirm } from '../../ui/changes'
import { AskAgain, useAgain } from '../account/again'
import { Frame, Middle } from './Frame'

// It is large, and most people never open it.
const Shell = lazy(() => import('./Shell').then((all) => ({ default: all.Shell })))

/** A terminal on a server itself, a tab of the server's page. Only for the owner of the install. */
export default function ServerTerminal({ server }: { server: ServerDetails }) {
  const me = api.useQuery('get', '/me')
  return (
    <Load query={me}>
      {(person) => (
        <AskAgain me={person} why="this gives control of a whole server">
          <Access server={server} />
        </AskAgain>
      )}
    </Load>
  )
}

function Access({ server }: { server: ServerDetails }) {
  const params = { path: { id: server.id } }
  const access = api.useQuery('get', '/servers/{id}/terminal-access', { params })
  const change = api.useMutation('put', '/servers/{id}/terminal-access')
  const again = useAgain()
  const [asking, setAsking] = useState(false)
  const [open, setOpen] = useState(false)
  const [error, setError] = useState<unknown>()

  const set = async (on: boolean) => {
    setError(undefined)
    setAsking(false)
    try {
      await again(() => change.mutateAsync({ params, body: { on } }))
    } catch (reason) {
      if (codeOf(reason) !== 'cancelled') setError(reason)
    }
    await access.refetch()
  }
  const end = async (reason?: Error) => {
    setOpen(false)
    let asked = false
    try {
      await again(async () => {
        // After signing in again, the next try is a new terminal.
        if (reason && !asked) {
          asked = true
          throw reason
        }
      })
      if (reason) setOpen(true)
    } catch (why) {
      if (codeOf(why) !== 'cancelled') setError(why)
    }
    void access.refetch()
  }

  if (open) {
    const path = `/servers/${encodeURIComponent(server.id)}/terminal`
    return (
      <Suspense fallback={<Frame title={server.name}>{null}</Frame>}>
        <Shell path={path} title={server.name} end={(reason) => void end(reason)} />
      </Suspense>
    )
  }
  return (
    <Load query={access}>
      {({ on }) => (
        <>
          <Frame
            title={server.name}
            actions={
              on && (
                <Button
                  look="warn-soft"
                  disabled={change.isPending}
                  onClick={() => void set(false)}
                >
                  Switch off
                </Button>
              )
            }
          >
            {on ? (
              <Middle title="Run commands on the server itself" error={error}>
                <p className="text-muted">
                  They run on the server, not in an app. The history shows that you opened a
                  terminal, but not what you do in it.
                </p>
                {server.kind === 'local' && (
                  <p className="text-muted">
                    Do not update Docker or Podnest here. Both would cut this terminal off in the
                    middle of the update. Sign in to the server over SSH for that.
                  </p>
                )}
                <Button
                  look="plain"
                  onClick={() => {
                    setError(undefined)
                    setOpen(true)
                  }}
                >
                  <SquareTerminal size={16} />
                  Open terminal
                </Button>
              </Middle>
            ) : (
              <Middle title="It is switched off." error={error}>
                <p className="text-muted">
                  Only an owner of this Podnest can switch it on and use it.
                </p>
                <Button look="go-soft" disabled={change.isPending} onClick={() => setAsking(true)}>
                  Switch on
                </Button>
              </Middle>
            )}
          </Frame>
          {asking && (
            <Confirm
              look="go"
              title={`Switch on the terminal of ${server.name}?`}
              action="Switch on"
              onConfirm={() => void set(true)}
              close={() => setAsking(false)}
            >
              {server.kind === 'local' && (
                <p>
                  Podnest itself runs on this server. A wrong command can stop it and all apps here.
                </p>
              )}
              <p className="text-muted">
                Whoever may use it can do everything on this server. Podnest asks for your sign-in
                before each terminal if the last one is over 10 minutes old.
              </p>
            </Confirm>
          )}
        </>
      )}
    </Load>
  )
}
