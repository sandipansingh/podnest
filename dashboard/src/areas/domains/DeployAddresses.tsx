import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { components } from '../../api/schema'
import { buttonLook } from '../../ui'
import { Section } from '../../ui/Card'
import { StateLine } from '../../ui/State'
import { List, Row } from '../../ui/Table'

type Certificate = components['schemas']['WildcardCertificate']

/** Whether every deploy gets its own address, which needs one certificate for all of them. */
export function DeployAddresses() {
  const can = useCan()
  // Only the first team may read it, and an install without a domain for apps has none.
  const { data } = api.useQuery(
    'get',
    '/domains/wildcard',
    {},
    {
      enabled: can('settings.read'),
      retry: false,
      refetchInterval: ({ state }) => (state.data?.state === 'ready' ? false : 30_000),
    },
  )
  if (!data?.host) return null
  return (
    <Section title="An address for each deploy">
      <List>
        <Row title={data.host} about={<About certificate={data} />}>
          {data.state === 'ready' ? (
            <StateLine look="live" word="On" />
          ) : (
            <>
              <StateLine
                look={data.state === 'failed' ? 'failed' : 'asleep'}
                word={data.state === 'failed' ? 'Failed' : 'Off'}
              />
              {can('connections.create') && (
                <Link to="/connections" className={buttonLook('plain')}>
                  Connect DNS account
                </Link>
              )}
            </>
          )}
        </Row>
      </List>
    </Section>
  )
}

function About({ certificate: { state, expires_at, problem } }: { certificate: Certificate }) {
  return (
    <>
      {state === 'missing' && 'Connect your DNS account to give every deploy its own address.'}
      {state === 'ready' && (
        <>
          Every deploy has its own address. Podnest renews the certificate by itself
          {expires_at ? (
            <>
              , the one of now ends on{' '}
              <time
                dateTime={new Date(expires_at).toISOString()}
                title={new Date(expires_at).toLocaleString()}
              >
                {new Date(expires_at).toLocaleDateString(undefined, { dateStyle: 'medium' })}
              </time>
            </>
          ) : null}
          .
        </>
      )}
      {problem && <p className="text-failed">{problem}</p>}
    </>
  )
}
