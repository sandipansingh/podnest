import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Field, Load, Panel } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Check, TextArea } from '../../ui/fields'
import { type Database, type Place, targetOf, useChanged, useConnection, useEngines } from './data'
import { addressesFrom, openFrom } from './form'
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

const onlyOwners =
  'Only an Owner of the first team, or a role with that permission, can set which addresses connect.'

/** Opening a database to the internet, and closing it again. */
export function Access({ database, place }: { database: Database; place: Place | undefined }) {
  const { id, name } = database
  const can = useCan()
  const mayUpdate = place !== undefined && can('databases.update', targetOf(place))
  // The list changes the firewall of the server, so this is a right of the first team.
  const named = can('servers.database_addresses')
  const settings = api.useQuery('get', '/settings', {}, { enabled: named, retry: false })
  const mayLimit = mayUpdate && named && settings.isSuccess
  const connection = useConnection(id)
  const engine = useEngines().data?.find((one) => one.id === database.database.engine)
  const [ask, setAsk] = useState<'open' | 'close' | 'limit'>()
  const [tls, setTls] = useState(true)
  const changed = useChanged()
  const change = api.useMutation('post', '/databases/{id}/public-access', {
    onSuccess: async (answer, { body }) => {
      const now = body.enabled ? 'open to the internet' : 'closed to the internet'
      const said =
        ask === 'limit' ? `The addresses for ${name} were changed.` : `${name} is ${now}.`
      await changed(said, answer)
      setAsk(undefined)
    },
  })
  const question = (wanted: 'open' | 'close' | 'limit') => () => {
    change.reset()
    setTls(true)
    setAsk(wanted)
  }
  const allowed = connection.data?.allowed_addresses ?? []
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
                  Open.{' '}
                  {allowed.length > 0
                    ? 'Only some addresses can connect.'
                    : 'Anyone on the internet can try to sign in.'}{' '}
                  Connections{' '}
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
              <Line
                action={
                  mayLimit && (
                    <Button look="plain" onClick={question('limit')}>
                      Change addresses
                    </Button>
                  )
                }
              >
                <p>
                  {allowed.length > 0
                    ? `Who can connect from outside: ${allowed.join(', ')}`
                    : 'Every address can connect from outside.'}
                </p>
                {mayUpdate && !mayLimit && <p className="text-muted">{onlyOwners}</p>}
              </Line>
              {found.certificate && <Certificate {...{ database, found, mayUpdate }} />}
            </>
          ) : (
            <Line
              action={
                mayUpdate &&
                (mayLimit || allowed.length === 0) && (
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
              {mayUpdate && !mayLimit && allowed.length > 0 && (
                <p className="text-muted">
                  It has a list of addresses that can connect. {onlyOwners} So you cannot open it.
                </p>
              )}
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
          fields={['port', 'allowed_addresses']}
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
          {mayLimit && <Addresses now={allowed} error={change.error} />}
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
      {ask === 'limit' && (
        <Ask
          look="warn"
          title={`Change who can connect to ${name}?`}
          action="Save"
          pending={change.isPending}
          error={change.error}
          fields={['allowed_addresses']}
          submit={(form) =>
            send({
              enabled: true,
              tls: connection.data?.tls ?? true,
              allowed_addresses: addressesFrom(form),
            })
          }
          close={() => setAsk(undefined)}
        >
          <p>
            The database does not restart. Programs at other addresses lose their connection at
            once.
          </p>
          <Addresses now={allowed} error={change.error} />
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

function Addresses({ now, error }: { now: string[]; error: unknown }) {
  return (
    <TextArea
      label="Only these addresses"
      name="allowed_addresses"
      rows={3}
      defaultValue={now.join('\n')}
      placeholder="203.0.113.7"
      hint="IP addresses or ranges such as 203.0.113.0/24, one on each line. Empty lets everybody in."
      error={error}
    />
  )
}

/** The file that programs check the database with, and a new one for another address. */
function Certificate(props: {
  database: Database
  found: NonNullable<ReturnType<typeof useConnection>['data']>
  mayUpdate: boolean
}) {
  const { database, found, mayUpdate } = props
  const { id, name } = database
  const [asks, setAsks] = useState(false)
  const changed = useChanged()
  const renew = api.useMutation('post', '/databases/{id}/certificate', {
    onSuccess: async (answer) => {
      await changed(`${name} has a new certificate.`, answer)
      setAsks(false)
    },
  })
  const names = found.certificate_names.filter((one) => one !== found.host)
  // What somebody typed last time comes after the server's own address. Without it in the field, the
  // next certificate would not name it any more.
  const extra = names.filter((one) => one !== found.public_host).at(-1)
  return (
    <>
      <Line
        action={
          <Button look="plain" onClick={() => save(found.certificate ?? '', found.host)}>
            Download the certificate
          </Button>
        }
      >
        <p>With its certificate, a program can check that it talks to this database.</p>
        <p className="text-muted">
          {names.length > 0
            ? `It is good for ${names.join(' and ')}. In PostgreSQL that is sslmode=verify-full with sslrootcert.`
            : 'It does not name the address of the server. In PostgreSQL, use sslmode=verify-ca with sslrootcert, or make a new one for verify-full.'}
        </p>
      </Line>
      {mayUpdate && (
        <Line
          action={
            <Button
              look="plain"
              onClick={() => {
                renew.reset()
                setAsks(true)
              }}
            >
              New certificate
            </Button>
          }
        >
          <p>Make a new one if the server or your programs use another address.</p>
        </Line>
      )}
      {renew.data && !('id' in renew.data) && <Waits />}
      {asks && (
        <Ask
          look="warn"
          title={`Make a new certificate for ${name}?`}
          action="New certificate"
          pending={renew.isPending}
          error={renew.error}
          fields={['address']}
          submit={(form) => {
            const address = String(form.get('address') ?? '').trim()
            renew.mutate({ params: { path: { id } }, body: { address: address || null } })
          }}
          close={() => setAsks(false)}
        >
          <p>
            Programs that check the old one cannot connect until they get the new one. The database
            restarts, so apps lose it for a moment.
          </p>
          <Field
            label="Another address"
            name="address"
            defaultValue={extra}
            hint={`A domain or IP address that programs use${found.public_host ? `, if it is not ${found.public_host}` : ''}. The new one is good for no other.`}
            error={renew.error}
          />
        </Ask>
      )}
    </>
  )
}
