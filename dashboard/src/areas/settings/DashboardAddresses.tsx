import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { TextArea } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { useRefresh } from '../projects/data'
import { linesOf } from './dashboard-addresses'

/** Who may open the dashboard, by IP address. Only an Owner of the install sees it. */
export function DashboardAddresses() {
  const may = useCan()('*')
  const query = api.useQuery('get', '/system/dashboard-addresses', {}, { enabled: may })
  const [open, setOpen] = useState(false)
  if (!may || query.error) return null
  return (
    <Section
      title="Who can open the dashboard"
      about="Keep the sign-in page away from everyone who is not at your office or in your VPN."
    >
      <Load query={query}>
        {({ allow, yours }) => (
          <List label="Who can open the dashboard">
            <Row
              title={allow.length ? 'Only some IP addresses' : 'Everyone'}
              about={
                allow.length ? (
                  <span className="font-mono">{allow.join(', ')}</span>
                ) : (
                  'They still have to sign in.'
                )
              }
            >
              <Button look="plain" onClick={() => setOpen(true)}>
                Change
              </Button>
            </Row>
            {open && <Change allow={allow} yours={yours} close={() => setOpen(false)} />}
          </List>
        )}
      </Load>
    </Section>
  )
}

type ChangeProps = { allow: string[]; yours?: string | null; close: () => void }

function Change({ allow, yours, close }: ChangeProps) {
  const refresh = useRefresh()
  // Whoever starts a list most likely wants to be on it.
  const [text, setText] = useState((allow.length ? allow : yours ? [yours] : []).join('\n'))
  const save = api.useMutation('put', '/system/dashboard-addresses', {
    onSuccess: async (answer, { body }) => {
      offerUndo(
        body.allow.length
          ? 'Only these addresses can open the dashboard now.'
          : 'Everyone can open the dashboard again.',
        answer,
      )
      await refresh()
      close()
    },
  })
  const send = (list: string[]) => save.mutate({ body: { allow: list } })
  return (
    <Window title="Who can open the dashboard" close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          send(linesOf(text))
        }}
      >
        <TextArea
          label="IP addresses"
          name="allow"
          value={text}
          onChange={(event) => setText(event.target.value)}
          placeholder={'203.0.113.7\n203.0.113.0/24'}
          hint={
            yours
              ? `One on each line. Yours is ${yours} now, and it has to be on the list.`
              : 'Podnest cannot see your own address, maybe because you come by IPv6. Open the dashboard by IPv4 to save a list.'
          }
          error={save.error}
        />
        <p className="text-muted">
          The API, API keys and AI tools then work only from there too. Webhooks, deploy hooks,
          public status pages and the sign-in of apps with a login gate stay open for everyone. If
          your address changes, run{' '}
          <span className="font-mono text-text">sudo podnest-admin open-dashboard</span> on the
          server.
        </p>
        <Problem error={save.error} fields={['allow']} />
        <div className="flex flex-wrap justify-end gap-2">
          {allow.length > 0 && (
            <Button look="plain" disabled={save.isPending} onClick={() => send([])}>
              Let everyone in
            </Button>
          )}
          <Button type="submit" disabled={save.isPending || linesOf(text).length === 0}>
            Save
          </Button>
        </div>
      </form>
    </Window>
  )
}
