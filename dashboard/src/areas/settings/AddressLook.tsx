import { Button, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { List, Row } from '../../ui/Table'
import { Status } from '../../ui/Status'
import { useChangeSettings } from './data'

type Props = { on: boolean; mayEdit: boolean }

/** Whether Podnest may ask somebody outside for the server's address. */
export function AddressLook({ on, mayEdit }: Props) {
  const save = useChangeSettings(
    on
      ? "Podnest no longer asks for the server's address."
      : "Podnest asks for the server's address after a restart.",
  )
  return (
    <Section title="Server address">
      <List label="Server address">
        <Row
          title={
            <span className="flex flex-wrap items-center gap-2">
              Warn when the address changed
              <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>
            </span>
          }
          about="After the server restarted, Podnest asks Cloudflare once which address the server has. If your domains do not lead there any more, you get a message."
        >
          {mayEdit && (
            <Button
              look={on ? 'warn-soft' : 'go-soft'}
              aria-label={`Switch the warning about a changed address ${on ? 'off' : 'on'}`}
              disabled={save.isPending}
              onClick={() => save.change({ 'address.look': !on })}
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
