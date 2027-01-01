import { Link } from '@tanstack/react-router'
import { Button, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { List, Row } from '../../ui/Table'
import { Status } from '../../ui/Status'
import { useChangeSettings } from './data'

type Props = { on: boolean; domain: string | null | undefined; mayEdit: boolean }

/** The page with numbers that a Prometheus of the person's own can read. */
export function Prometheus({ on, domain, mayEdit }: Props) {
  const save = useChangeSettings(`The Prometheus page was switched ${on ? 'off' : 'on'}.`)
  const address = `${domain ? `https://${domain}` : window.location.origin}/api/v1/metrics`
  return (
    <Section
      title="Prometheus"
      about="For people who run their own Prometheus and want its charts of CPU and memory."
    >
      <List label="Prometheus">
        <Row
          title={
            <span className="flex flex-wrap items-center gap-2">
              Page with numbers
              <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>
            </span>
          }
          about={
            on ? (
              <>
                Read it at <span className="font-mono text-text">{address}</span> with an{' '}
                <Link to="/api-keys" className="text-text underline">
                  API key
                </Link>{' '}
                that may see usage. New numbers come only while{' '}
                <Link to="/servers/alerts" className="text-text underline">
                  site checks and usage
                </Link>{' '}
                are on.
              </>
            ) : (
              'Nobody can read it while it is off.'
            )
          }
        >
          {mayEdit && (
            <Button
              look={on ? 'warn-soft' : 'go-soft'}
              aria-label={`Switch the Prometheus page ${on ? 'off' : 'on'}`}
              disabled={save.isPending}
              onClick={() => save.change({ 'metrics.enabled': !on })}
            >
              {on ? 'Switch off' : 'Switch on'}
            </Button>
          )}
        </Row>
      </List>
      <Problem error={save.error} />
    </Section>
  )
}
