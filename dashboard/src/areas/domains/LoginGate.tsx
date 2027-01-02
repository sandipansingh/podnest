import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { nounOf } from '../projects/noun'
import { SharedAccess, useShared } from '../site-rules/VisitorAccess'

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
  const noun = nounOf(app)
  const shared = useShared(app)?.shared
  const close = () => {
    setAsking(false)
    change.reset()
  }

  return (
    <Section title="Login gate">
      <SharedAccess app={app} />
      <Load query={gate}>
        {({ on }) => (
          <>
            <List>
              <Row
                title={
                  <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
                    {on
                      ? `Only your team can open this ${noun}`
                      : shared
                        ? `This ${noun} has no login gate of its own`
                        : `Everyone can open this ${noun}`}
                    <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>
                  </span>
                }
                about={
                  on
                    ? `At all its addresses, visitors first sign in to Podnest. People who can see the ${noun} there get in.`
                    : `Switch the gate on to let in only people who can see the ${noun} in Podnest. It covers all its addresses.`
                }
              >
                {mayChange && (
                  <Button look={on ? 'warn-soft' : 'go-soft'} onClick={() => setAsking(true)}>
                    {on ? 'Switch the gate off' : 'Switch the gate on'}
                  </Button>
                )}
              </Row>
            </List>
            {asking && (
              <Confirm
                look={on ? 'warn' : 'go'}
                title={
                  on
                    ? shared
                      ? `Switch off the login gate of ${app.name}?`
                      : `Let everyone open ${app.name}?`
                    : `Let only your team open ${app.name}?`
                }
                action={on ? 'Switch off' : 'Switch on'}
                pending={change.isPending}
                error={change.error}
                onConfirm={() => change.mutate({ ...here, body: { on: !on } })}
                close={close}
              >
                {on && shared ? (
                  <p>Then only the choice for the whole environment or project counts.</p>
                ) : on ? (
                  <p>Everyone on the internet can then open the {noun}, at all its addresses.</p>
                ) : (
                  <>
                    <p>
                      Visitors then have to sign in to Podnest, at all addresses of the {noun}.
                      Other programs that call the {noun} are refused.
                    </p>
                    <p className="text-muted">
                      A live connection (WebSocket) that is already open can stay open for up to an
                      hour.
                    </p>
                  </>
                )}
              </Confirm>
            )}
          </>
        )}
      </Load>
    </Section>
  )
}
