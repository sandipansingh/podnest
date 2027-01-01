import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { SignInDays } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'

const choices = [1, 7, 30, 90]
const inWords = (days: number) => (days === 1 ? '1 day' : `${days} days`)

/** How long people stay signed in, for the whole install. */
export function SignInLength() {
  const length = api.useQuery('get', '/sign-in-days')
  return (
    <Section
      title="How long a sign-in lasts"
      about="After this time, people sign in again in that browser."
    >
      <Load query={length}>{(saved) => <Setting {...saved} />}</Load>
    </Section>
  )
}

function Setting({ days }: SignInDays) {
  const can = useCan()
  const refresh = useRefresh()
  const [open, setOpen] = useState(false)
  const save = api.useMutation('put', '/sign-in-days', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`A sign-in lasts ${inWords(body.days)} now.`, answer)
      setOpen(false)
      await refresh()
    },
  })
  return (
    <>
      <List label="How long a sign-in lasts">
        <Row title={inWords(days)} about="For everybody here, in every team.">
          {can('settings.update') && (
            <Button look="plain" onClick={() => setOpen(true)}>
              Change
            </Button>
          )}
        </Row>
      </List>
      {open && (
        <FormWindow
          title="How long a sign-in lasts"
          action="Save"
          pending={save.isPending}
          error={save.error}
          fields={['days']}
          send={(form) => save.mutate({ body: { days: Number(form.get('days')) } })}
          close={() => {
            save.reset()
            setOpen(false)
          }}
        >
          <Select
            ref={focus}
            label="People stay signed in for"
            name="days"
            defaultValue={days}
            error={save.error}
          >
            {choices.map((one) => (
              <option key={one} value={one}>
                {inWords(one)}
              </option>
            ))}
          </Select>
          <p>
            A shorter time counts at once: who signed in longer ago is signed out, and that can be
            you too. A longer time counts from the next sign-in on.
          </p>
        </FormWindow>
      )}
    </>
  )
}
