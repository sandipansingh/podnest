import { Link } from '@tanstack/react-router'
import { api } from '../../api/client'
import { useCan } from '../../api/access'
import { Button, Problem } from '../../ui'
import { CopyButton } from '../../ui/Copy'
import { Section } from '../../ui/Card'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { useChangeSettings } from '../settings/data'

/** The address for AI apps that cannot start a program. Only the first team sees the settings. */
export function ByAddress() {
  const settings = api.useQuery('get', '/settings').data
  const mayEdit = useCan()('settings.update')
  const on = settings?.values['mcp.by_address'] === true
  const save = useChangeSettings(`The address for AI apps was switched ${on ? 'off' : 'on'}.`)
  if (!settings) return null
  const domain = settings.dashboard_domain
  const address = `https://${domain}/mcp`
  return (
    <Section
      title="AI apps that run elsewhere"
      about="For apps such as ChatGPT and claude.ai, which take the address of an MCP server."
    >
      <List label="AI apps that run elsewhere">
        <Row
          title={
            <span className="flex flex-wrap items-center gap-2">
              Address for AI apps
              <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>
            </span>
          }
          about={
            !domain ? (
              'This needs a domain for the dashboard first.'
            ) : on ? (
              <span className="flex flex-wrap items-center gap-2">
                <span className="font-mono break-all text-text">{address}</span>
                <CopyButton text={address} label="address for AI apps" className="h-8 py-0" />
              </span>
            ) : (
              'Everybody in a team can then let such an app in, with at most their own rights. What it reads goes to the company behind it.'
            )
          }
        >
          {mayEdit && (domain || on) && (
            <Button
              look={on ? 'warn-soft' : 'go-soft'}
              aria-label={`Switch the address for AI apps ${on ? 'off' : 'on'}`}
              disabled={save.isPending}
              onClick={() => save.change({ 'mcp.by_address': !on })}
            >
              {on ? 'Switch off' : 'Switch on'}
            </Button>
          )}
        </Row>
      </List>
      {domain && (
        <p className="text-muted">
          Switching it off closes only this address. The keys that AI apps got still work for the
          API until you delete them under{' '}
          <Link to="/api-keys" className="underline">
            API keys
          </Link>
          .
        </p>
      )}
      <Problem error={save.error} />
    </Section>
  )
}
