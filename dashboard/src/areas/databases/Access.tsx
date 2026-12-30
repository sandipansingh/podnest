import type { UseQueryResult } from '@tanstack/react-query'
import { useState } from 'react'
import { api, codeOf } from '../../api/client'
import type { PublicAccess } from '../../api/schema'
import { Button, Field, Load, Planned } from '../../ui'
import { Confirm } from '../../ui/changes'
import { type Connection, type Database, type Engine, useChanged } from './data'
import { openFrom } from './form'
import { Part, Values, Waits } from './parts'

/** Opening a database to the internet, and closing it again. */
export function Access(props: {
  database: Database
  connection: UseQueryResult<Connection>
  engine: Engine | undefined
}) {
  const { id, name } = props.database
  const [wanted, setWanted] = useState<PublicAccess>()
  const changed = useChanged()
  const change = api.useMutation('post', '/databases/{id}/public-access', {
    onSuccess: async (answer, { body }) => {
      setWanted(undefined)
      const now = body.enabled ? 'open to the internet' : 'closed to the internet'
      await changed(`${name} is ${now}.`, answer)
    },
  })
  const ask = (access: PublicAccess) => {
    change.reset()
    setWanted(access)
  }
  if (codeOf(change.error) === 'not_built_yet') {
    return (
      <Part title="Access from the internet">
        <Planned />
      </Part>
    )
  }
  return (
    <Part title="Access from the internet">
      <Load query={props.connection}>
        {(found) =>
          found.public_port ? (
            <>
              <p>Open. Anyone on the internet can try to sign in.</p>
              <Values
                of={[
                  ['Host', found.public_host],
                  ['Port', found.public_port],
                ]}
              />
              <Button look="plain" onClick={() => ask({ enabled: false })}>
                Close it
              </Button>
            </>
          ) : (
            <form
              className="flex w-full max-w-sm flex-col items-start gap-4"
              onSubmit={(event) => {
                event.preventDefault()
                ask(openFrom(new FormData(event.currentTarget)))
              }}
            >
              <p>Closed. Only apps in the same environment can reach it.</p>
              <Field
                label="Port"
                name="port"
                type="number"
                min={1}
                max={65535}
                hint="Empty picks a free one."
                error={change.error}
              />
              {props.engine?.tls ? (
                <label className="flex items-center gap-2">
                  <input type="checkbox" name="tls" defaultChecked />
                  Encrypt connections (TLS)
                </label>
              ) : (
                <p className="text-muted">
                  This kind of database cannot encrypt connections here, so others on the way can
                  read the password and the data.
                </p>
              )}
              <Button look="plain" type="submit">
                Open to the internet
              </Button>
            </form>
          )
        }
      </Load>
      {change.data && !('id' in change.data) && <Waits />}
      {wanted && (
        <Confirm
          title={wanted.enabled ? `Open ${name} to the internet?` : `Close ${name}?`}
          action={wanted.enabled ? 'Open to the internet' : 'Close it'}
          pending={change.isPending}
          error={change.error}
          onConfirm={() => change.mutate({ params: { path: { id } }, body: wanted })}
          close={() => setWanted(undefined)}
        >
          {wanted.enabled ? (
            <>
              Anyone in the world can then try passwords on it, and a weak one is found quickly.
              {!wanted.tls &&
                ' Without TLS, others on the way can read the password and all data.'}{' '}
              Apps on Podnest do not need this.
            </>
          ) : (
            'Programs outside Podnest can no longer connect.'
          )}
        </Confirm>
      )}
    </Part>
  )
}
