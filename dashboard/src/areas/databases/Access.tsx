import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Field, Load, Panel } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { type Database, type Place, targetOf, useChanged, useConnection, useEngines } from './data'
import { openFrom } from './form'
import { Ask, Line, Values, Waits } from './parts'

function save(certificate: string, name: string) {
  const address = URL.createObjectURL(new Blob([certificate], { type: 'application/x-pem-file' }))
  const link = document.createElement('a')
  link.href = address
  link.download = `${name}.pem`
  link.click()
  URL.revokeObjectURL(address)
}

/** Such as MySQL, which cannot be told to refuse them. */
const alsoPlain =
  'This kind of database also lets programs in that do not encrypt. Switch TLS on in every program that connects from outside.'

/** Opening a database to the internet, and closing it again. */
export function Access({ database, place }: { database: Database; place: Place | undefined }) {
  const { id, name } = database
  const can = useCan()
  const mayUpdate = place !== undefined && can('databases.update', targetOf(place))
  const connection = useConnection(id)
  const engine = useEngines().data?.find((one) => one.id === database.database.engine)
  const [ask, setAsk] = useState<'open' | 'close'>()
  const [tls, setTls] = useState(true)
  const changed = useChanged()
  const change = api.useMutation('post', '/databases/{id}/public-access', {
    onSuccess: async (answer, { body }) => {
      const now = body.enabled ? 'open to the internet' : 'closed to the internet'
      await changed(`${name} is ${now}.`, answer)
      setAsk(undefined)
    },
  })
  const question = (wanted: 'open' | 'close') => () => {
    change.reset()
    setTls(true)
    setAsk(wanted)
  }
  const send = (body: ReturnType<typeof openFrom>) =>
    change.mutate({ params: { path: { id } }, body })
  return (
    <Section title="Access from the internet">
      <Load query={connection}>
        {(found) =>
          found.public_port ? (
            <>
              <Line
                action={
                  mayUpdate && (
                    <Button look="warn-soft" onClick={question('close')}>
                      Close it
                    </Button>
                  )
                }
              >
                <p>
                  Open. Anyone on the internet can try to sign in. Connections{' '}
                  {!found.tls
                    ? 'are not encrypted.'
                    : found.tls_only
                      ? 'are always encrypted (TLS).'
                      : 'can be encrypted (TLS).'}
                  {!found.public_host && ' Programs reach it at the address of this server.'}
                </p>
                {found.tls && !found.tls_only && <p className="text-muted">{alsoPlain}</p>}
              </Line>
              <Panel>
                <Values
                  of={[
                    ['Host', found.public_host],
                    ['Port', found.public_port],
                  ]}
                />
              </Panel>
              {found.certificate && (
                <Line
                  action={
                    <Button look="plain" onClick={() => save(found.certificate ?? '', found.host)}>
                      Download the certificate
                    </Button>
                  }
                >
                  <p>With its certificate, a program can check that it talks to this database.</p>
                  <p className="text-muted">
                    In PostgreSQL that is sslmode=verify-ca with sslrootcert.
                  </p>
                </Line>
              )}
            </>
          ) : (
            <Line
              action={
                mayUpdate && (
                  <Button look="warn-soft" onClick={question('open')}>
                    Open to the internet
                  </Button>
                )
              }
            >
              <p>Closed. Only apps in the same environment can reach it.</p>
              <p className="text-muted">
                Open it for a program that runs somewhere else. Apps on Podnest do not need this.
              </p>
            </Line>
          )
        }
      </Load>
      {change.data && !('id' in change.data) && <Waits />}
      {ask === 'open' && (
        <Ask
          look="warn"
          title={`Open ${name} to the internet?`}
          action="Open to the internet"
          pending={change.isPending}
          error={change.error}
          fields={['port']}
          submit={(form) => send(openFrom(form))}
          close={() => setAsk(undefined)}
        >
          <p>
            Anyone in the world can then try passwords on it, and a weak one is found quickly. The
            database restarts, so apps lose it for a moment.
          </p>
          <Field
            label="Port"
            name="port"
            type="number"
            min={1024}
            max={65535}
            hint="Empty picks a free one."
            error={change.error}
          />
          {engine?.tls && (
            <Check
              label="Encrypt connections (TLS)"
              name="tls"
              checked={tls}
              onChange={(event) => setTls(event.target.checked)}
            />
          )}
          {engine && (
            <p className="text-muted">
              {!engine.tls
                ? 'This kind of database cannot encrypt connections here, so others on the way can read the password and all data.'
                : !tls
                  ? 'Without TLS, others on the way can read the password and all data.'
                  : !engine.tls_only && alsoPlain}
            </p>
          )}
        </Ask>
      )}
      {ask === 'close' && (
        <Confirm
          look="warn"
          title={`Close ${name}?`}
          action="Close it"
          pending={change.isPending}
          error={change.error}
          onConfirm={() => send({ enabled: false })}
          close={() => setAsk(undefined)}
        >
          Programs outside this server can no longer connect. The database restarts, so apps lose it
          for a moment.
        </Confirm>
      )}
    </Section>
  )
}
