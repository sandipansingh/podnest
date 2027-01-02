import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { HistoryLimit } from '../../api/schema'
import { Button } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow, List, Section, time } from '../teams/parts'

const CHOICES = [
  { days: 90, word: '90 days' },
  { days: 180, word: '180 days' },
  { days: 365, word: '1 year' },
  { days: 730, word: '2 years' },
]
const inWords = (days: number | null | undefined) =>
  CHOICES.find((one) => one.days === days)?.word ?? 'For good'

/** How long the history of the whole install is kept. Only the first team sees it. */
export function Keeping() {
  const limit = api.useQuery('get', '/audit-events/limit', {}, { retry: false })
  if (!limit.data) return null
  return (
    <Section title="How long the history is kept">
      <Setting {...limit.data} now={limit.dataUpdatedAt} />
    </Section>
  )
}

function Setting({ days, begins_at: beginsAt, now }: HistoryLimit & { now: number }) {
  const can = useCan()
  const refresh = useRefresh()
  const [open, setOpen] = useState(false)
  const save = api.useMutation('put', '/audit-events/limit', {
    onSuccess: async (answer) => {
      offerUndo('The choice is saved.', answer)
      setOpen(false)
      await refresh()
    },
  })
  const waits = beginsAt != null && beginsAt > now
  return (
    <>
      <List>
        <Row
          title={inWords(days)}
          about={
            waits
              ? `For every team here. Older records are deleted from ${time(beginsAt)} on.`
              : 'For every team here.'
          }
        >
          {can('settings.update') && (
            <Button look="plain" onClick={() => setOpen(true)}>
              Change
            </Button>
          )}
        </Row>
      </List>
      {open && (
        <FormWindow
          title="How long the history is kept"
          action="Save"
          pending={save.isPending}
          error={save.error}
          fields={['days']}
          send={(form) => save.mutate({ body: { days: Number(form.get('days')) || null } })}
          close={() => {
            save.reset()
            setOpen(false)
          }}
        >
          <Select
            ref={focus}
            label="Keep records for"
            name="days"
            defaultValue={days ?? ''}
            error={save.error}
          >
            <option value="">For good</option>
            {CHOICES.map((one) => (
              <option key={one.days} value={one.days}>
                {one.word}
              </option>
            ))}
          </Select>
          <p>
            Older records of every team are deleted for good, for the first time in 7 days. Until
            then you can take this back. What is gone from the history can no longer be undone.
          </p>
        </FormWindow>
      )}
    </>
  )
}
