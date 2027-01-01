import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { AppDefaults as Defaults, Team } from '../../api/schema'
import { Button, Field, Load } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { amountsInWords, readAmounts } from './amounts'
import { FormWindow, List, Section } from './parts'

/** What a new app gets if nobody says how much it may use. */
export function AppDefaults({ team }: { team: Team }) {
  const params = { path: { id: team.id } }
  const defaults = api.useQuery('get', '/teams/{id}/app-defaults', { params })
  return (
    <Section
      title="New apps"
      about="What a new app may use, unless somebody chooses something else for it. Apps that are there already stay as they are. Compose projects, databases and one-click services do not use this."
    >
      <Load query={defaults}>{(found) => <Current team={team} defaults={found} />}</Load>
    </Section>
  )
}

function Current({ team, defaults }: { team: Team; defaults: Defaults }) {
  const [open, setOpen] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const change = api.useMutation('put', '/teams/{id}/app-defaults', {
    onSuccess: async (answer) => {
      offerUndo('The defaults for new apps were changed.', answer)
      await refresh()
      setOpen(false)
    },
  })
  const { cpu, memory } = amountsInWords(defaults)
  return (
    <List>
      <Row
        title={`${memory ?? '512 MB'} of memory`}
        about={cpu ? `${cpu} of the processor` : 'No limit for the processor'}
      >
        {can('limits.update', { team_id: team.id }) && (
          <Button look="plain" onClick={() => setOpen(true)}>
            Change defaults
          </Button>
        )}
      </Row>
      {open && (
        <FormWindow
          title="Defaults for new apps"
          action="Save defaults"
          pending={change.isPending}
          error={change.error}
          fields={['memory_mb', 'cpu_milli']}
          send={(form) => {
            const { memory_mb = null, cpu_milli = null } = readAmounts(form)
            const body = { memory_mb, cpu_milli }
            change.mutate({ params: { path: { id: team.id } }, body })
          }}
          close={() => {
            change.reset()
            setOpen(false)
          }}
        >
          <Field
            label="Memory in MB"
            name="memory_mb"
            type="number"
            min="16"
            step="1"
            defaultValue={defaults.memory_mb ?? undefined}
            hint="Empty means 512."
            error={change.error}
          />
          <Field
            label="Processor cores"
            name="cpu_milli"
            type="number"
            min="0.01"
            step="any"
            defaultValue={defaults.cpu_milli ? defaults.cpu_milli / 1000 : undefined}
            hint="Such as 0.5. Empty means no limit."
            error={change.error}
          />
        </FormWindow>
      )}
    </List>
  )
}
