import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Load, Panel } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { LOCAL_SERVER } from './tunnel'

/** Whether visitors of an app have to sign in, and the switch for it. */
export function LoginGate({ app, mayChange }: { app: Service; mayChange: boolean }) {
  const queries = useQueryClient()
  const [asking, setAsking] = useState(false)
  const here = { params: { path: { id: app.id } } }
  const gate = api.useQuery('get', '/services/{id}/login-gate', here)
  const change = api.useMutation('put', '/services/{id}/login-gate', {
    onSuccess: async (answer, { body }) => {
      setAsking(false)
      offerUndo(`The login gate of ${app.name} was switched ${body.on ? 'on' : 'off'}.`, answer)
      await queries.invalidateQueries({ queryKey: ['get', '/services/{id}/login-gate'] })
    },
  })
  const close = () => {
    setAsking(false)
    change.reset()
  }
  // The gate cannot ask Podnest from another server yet, so nobody would get in.
  const elsewhere = app.server_id !== LOCAL_SERVER

  return (
    <section aria-labelledby="login-gate" className="flex flex-col gap-3">
      <h2 id="login-gate" className="font-medium">
        Login gate
      </h2>
      <Load query={gate}>
        {({ on }) => (
          <Panel>
            <div className="flex flex-col items-start gap-3">
              <p>
                <strong className="font-medium">{on ? 'On' : 'Off'}: </strong>
                {on
                  ? 'only people of your team who can see this app in Podnest can open it.'
                  : 'everyone who knows an address of this app can open it.'}
              </p>
              <p className="text-muted">
                The gate covers all addresses of the app: the one from Podnest and your own domains.
              </p>
              {elsewhere && (
                <p className={on ? 'text-failed' : 'text-muted'}>
                  This app runs on another server, where the gate does not work yet.{' '}
                  {on && 'Nobody can open the app until you switch the gate off.'}
                </p>
              )}
              {mayChange && (on || !elsewhere) && (
                <Button look="plain" onClick={() => setAsking(true)}>
                  {on ? 'Switch the gate off' : 'Switch the gate on'}
                </Button>
              )}
            </div>
            {asking && (
              <Confirm
                title={
                  on ? `Let everyone open ${app.name}?` : `Let only your team open ${app.name}?`
                }
                action={on ? 'Switch off' : 'Switch on'}
                pending={change.isPending}
                error={change.error}
                onConfirm={() => change.mutate({ ...here, body: { on: !on } })}
                close={close}
              >
                {on ? (
                  <p>Everyone on the internet can then open the app, at all its addresses.</p>
                ) : (
                  <>
                    <p>
                      Visitors then have to sign in to Podnest, at all addresses of the app. Other
                      programs that call the app are refused.
                    </p>
                    <p className="text-muted">
                      A live connection (WebSocket) that is already open can stay open for up to an
                      hour.
                    </p>
                  </>
                )}
              </Confirm>
            )}
          </Panel>
        )}
      </Load>
    </section>
  )
}
