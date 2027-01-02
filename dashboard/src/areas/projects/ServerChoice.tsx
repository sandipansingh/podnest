import { useState } from 'react'
import { Select } from '../../ui/fields'
import { useServers } from '../servers/data'
import { choicesFor } from './server-choice'

type Props = {
  teamId: string
  /** The one that is chosen at first, instead of Podnest's own. */
  first?: string
  /** What someone has to know about the choice. */
  hint?: string
  /** Whether people visit it, so that its domains lead to that server. */
  visited?: boolean
  error: unknown
}

/** On which server something new runs, as the field `server_id`. With one server there is no choice. */
export function ServerChoice({ teamId, first = '', visited = true, error, ...props }: Props) {
  const servers = choicesFor(useServers().data ?? [], teamId)
  const [chosen, setChosen] = useState(first)
  const now = servers.find(({ id }) => id === chosen) ?? servers.find(({ off }) => !off)
  if (!now) return null
  if (servers.length === 1) {
    // The API takes Podnest's own server if none is named, also if that one runs no apps.
    return now.own ? null : <input type="hidden" name="server_id" value={now.id} />
  }
  const hint = props.hint ?? 'Apps and databases reach each other by name only on the same server.'
  return (
    <Select
      label="Server"
      name="server_id"
      value={now.id}
      onChange={(event) => setChosen(event.target.value)}
      hint={visited && !now.own ? `${hint} Its domains must point to this server.` : hint}
      error={error}
    >
      {servers.map(({ id, label, off }) => (
        <option key={id} value={id} disabled={off}>
          {label}
        </option>
      ))}
    </Select>
  )
}
