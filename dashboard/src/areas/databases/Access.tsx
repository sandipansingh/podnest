import type { UseQueryResult } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '../../api/client'
import type { DatabaseConnection, PublicAccess } from '../../api/schema'
import { Button, Field, Load } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { type Database, type Engine, useChanged } from './data'
import { openFrom } from './form'
import { Part, Values, Waits } from './parts'

function save(certificate: string, name: string) {
  const address = URL.createObjectURL(new Blob([certificate], { type: 'application/x-pem-file' }))
  const link = document.createElement('a')
  link.href = address
  link.download = `${name}.pem`
  link.click()
  URL.revokeObjectURL(address)
}

/** Such as PostgreSQL, which cannot be told to refuse them. */
const alsoPlain =
  'This kind of database also lets programs in that do not encrypt. Switch TLS on in every program that connects from outside.'

/** Opening a database to the internet, and closing it again. */
export function Access(props: {
  database: Database
  connection: UseQueryResult<DatabaseConnection>
  engine: Engine | undefined
}) {
  const { id, name } = props.database
  const [wanted, setWanted] = useState<PublicAccess>()
  const changed = useChanged()
  const change = api.useMutation('post', '/databases/{id}/public-access', {
    onSuccess: async (answer, { body }) => {
      const now = body.enabled ? 'open to the internet' : 'closed to the internet'
      await changed(`${name} is ${now}.`, answer)
      setWanted(undefined)
    },
  })
  const ask = (access: PublicAccess) => {
    change.reset()
    setWanted(access)
  }
  return (
    <Part title="Access from the internet">
      <Load query={props.connection}>
        {(found) =>
          found.public_port ? (
            <>
              <p>
                Open. Anyone on the internet can try to sign in. Connections{' '}
                {!found.tls
                  ? 'are not encrypted.'
                  : found.tls_only
                    ? 'are always encrypted (TLS).'
                    : 'can be encrypted (TLS).'}
                {!found.public_host && ' Programs reach it at the address of this server.'}
              </p>
              {found.tls && !found.tls_only && <p>{alsoPlain}</p>}
              <Values
                of={[
                  ['Host', found.public_host],
                  ['Port', found.public_port],
                ]}
              />
              {found.certificate && (
                <>
                  <p className="text-muted">
                    With this certificate, a program can check that it really talks to this
                    database. In PostgreSQL that is sslmode=verify-ca with sslrootcert.
                  </p>
                  <Button look="plain" onClick={() => save(found.certificate ?? '', found.host)}>
                    Download the certificate
                  </Button>
                </>
              )}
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
                min={1024}
                max={65535}
                hint="Empty picks a free one."
                error={change.error}
              />
              {props.engine?.tls ? (
                <Check label="Encrypt connections (TLS)" name="tls" defaultChecked />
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
              {!wanted.tls
                ? ' Without TLS, others on the way can read the password and all data.'
                : !props.engine?.tls_only && ` ${alsoPlain}`}{' '}
              The database restarts, so apps lose it for a moment. Apps on Podnest do not need this.
            </>
          ) : (
            'Programs outside this server can no longer connect. The database restarts, so apps lose it for a moment.'
          )}
        </Confirm>
      )}
    </Part>
  )
}
