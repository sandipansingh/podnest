import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '../../api/client'
import type { ServerDetails } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { Window } from '../../ui/Window'

/** Which server receives the visitors of this one. Only there if it can be another one. */
export function Front({ server }: { server: ServerDetails }) {
  const params = { path: { id: server.id } }
  const front = api.useQuery('get', '/servers/{id}/front', { params })
  const [open, setOpen] = useState(false)
  if (!front.data) return null
  const { through, behind, possible } = front.data
  if (behind.length > 0) {
    return (
      <Section title="Visitors">
        <p>Visitors of {behind.map(({ name }) => name).join(', ')} come through this server.</p>
      </Section>
    )
  }
  if (!through && possible.length === 0) return null
  return (
    <Section title="Visitors">
      <List label="Visitors">
        <Row
          title={through ? `They come through ${through.name}` : 'They come to this server itself'}
          about="Use another server if only that one can be reached from the internet, such as behind a router at home."
        >
          <Button look="plain" onClick={() => setOpen(true)}>
            Change
          </Button>
        </Row>
      </List>
      {open && (
        <Change
          server={server}
          now={through?.id ?? ''}
          possible={possible}
          close={() => setOpen(false)}
        />
      )}
    </Section>
  )
}

type ChangeProps = {
  server: ServerDetails
  now: string
  possible: { id: string; name: string }[]
  close: () => void
}

function Change({ server, now, possible, close }: ChangeProps) {
  const queries = useQueryClient()
  const [chosen, setChosen] = useState(now)
  const front = possible.find(({ id }) => id === chosen)
  const save = api.useMutation('put', '/servers/{id}/front', {
    onSuccess: async (answer) => {
      close()
      offerUndo(`The way of visitors to ${server.name} was changed.`, answer)
      await queries.invalidateQueries()
    },
  })
  return (
    <Window title={`How do visitors reach ${server.name}?`} close={close}>
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const params = { path: { id: server.id } }
          save.mutate({ params, body: { through: chosen || null } })
        }}
      >
        <Select
          label="Visitors come"
          value={chosen}
          onChange={(event) => setChosen(event.target.value)}
        >
          <option value="">to this server itself</option>
          {possible.map(({ id, name }) => (
            <option key={id} value={id}>
              through {name}
            </option>
          ))}
        </Select>
        {front && (
          <p>
            {front.name} must reach port 443 of {server.name} ({server.host}).
          </p>
        )}
        {chosen !== now && (
          <p>
            The domains of its apps must then lead to {front?.name ?? server.name}, which gets new
            certificates for them. Until that is done, the sites can be away for some minutes.
          </p>
        )}
        <Problem error={save.error} />
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={save.isPending || chosen === now}>
            Save
          </Button>
        </div>
      </form>
    </Window>
  )
}
