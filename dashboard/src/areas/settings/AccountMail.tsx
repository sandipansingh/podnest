import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { AccountMailSettings } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'

const states = {
  on: { look: 'live', word: 'On' },
  off: { look: 'asleep', word: 'Off' },
  changed: { look: 'building', word: 'Check it again' },
} as const

/** Which email connection sends links for new passwords and codes for new emails. */
export function AccountMail() {
  const mail = api.useQuery('get', '/account-mail')
  return (
    <Section
      title="Emails about accounts"
      about="With an email connection, people can use “Forgot password” and change their own email."
    >
      <Load query={mail}>{(saved) => <Setting saved={saved} />}</Load>
    </Section>
  )
}

function Setting({ saved }: { saved: AccountMailSettings }) {
  // Whoever chooses the connection can read the links, so the server wants every right for it.
  const mayEdit = useCan()('*')
  const refresh = useRefresh()
  const [open, setOpen] = useState(false)
  const save = api.useMutation('put', '/account-mail', {
    onSuccess: async (answer, { body }) => {
      offerUndo(
        body.target_id ? 'Emails about accounts are on.' : 'Emails about accounts are off.',
        answer,
      )
      setOpen(false)
      await refresh()
    },
  })
  const { state, target_id: chosen, choices } = saved
  const name = choices.find(({ id }) => id === chosen)?.name
  const about = {
    on: `Sent with ${name}.`,
    off:
      choices.length > 0
        ? 'Choose which of your email connections sends them.'
        : 'There is no email connection yet. Add one as a place for alerts first.',
    changed: name
      ? `${name} was changed since you chose it, so nothing is sent. Choose it again if the change is right.`
      : 'The connection was removed, so nothing is sent.',
  }[state]
  return (
    <>
      <List label="Emails about accounts">
        <Row
          title={
            <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
              New passwords and emails
              <Status look={states[state].look}>{states[state].word}</Status>
            </span>
          }
          about={about}
        >
          {mayEdit && (
            <>
              {state !== 'off' && (
                <Button
                  look="warn-soft"
                  disabled={save.isPending}
                  onClick={() => save.mutate({ body: { target_id: null } })}
                >
                  Switch off
                </Button>
              )}
              {choices.length > 0 ? (
                <Button look="plain" onClick={() => setOpen(true)}>
                  {state === 'off' ? 'Switch on' : 'Choose'}
                </Button>
              ) : (
                <Link to="/servers/alert-places" className="underline">
                  Add one
                </Link>
              )}
            </>
          )}
        </Row>
      </List>
      {!open && <Problem error={save.error} />}
      {open && (
        <FormWindow
          title="Emails about accounts"
          action="Use it"
          pending={save.isPending}
          error={save.error}
          fields={['target_id']}
          send={(form) => save.mutate({ body: { target_id: String(form.get('target_id')) } })}
          close={() => {
            save.reset()
            setOpen(false)
          }}
        >
          <Select
            ref={focus}
            label="Send with"
            name="target_id"
            defaultValue={chosen && name ? chosen : undefined}
            error={save.error}
          >
            {choices.map((one) => (
              <option key={one.id} value={one.id}>
                {one.name}
              </option>
            ))}
          </Select>
          <p className="text-building">
            Whoever can read what this connection sends can set new passwords for the people of this
            Podnest. Choose only a mail server that you trust.
          </p>
        </FormWindow>
      )}
    </>
  )
}
