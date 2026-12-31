import type { PrivateSubmodule } from '../../api/schema'
import { Load } from '../../ui'
import { TextArea } from '../../ui/fields'
import { useConnections } from '../connections/data'
import { SUBMODULES } from './settings'

type Props = { teamId: string; saved: PrivateSubmodule[] }

/** The private repositories that Git submodules may come from, with one field for each connection. */
export function PrivateSubmodules({ teamId, saved }: Props) {
  // Until the list is there, the form has no such field, and what is saved stays.
  return (
    <Load query={useConnections()}>
      {(all) => {
        const usable = all.filter((one) => one.kind === 'git' && one.team_id === teamId)
        const hidden = new Set(saved.map((one) => one.connection_id))
        for (const { id } of usable) hidden.delete(id)
        const fields = [
          ...usable.map(({ id, name }) => ({ id, label: `Private submodules from ${name}` })),
          ...[...hidden].map((id) => ({
            id,
            label: 'Private submodules from a connection that you cannot see',
          })),
        ]
        return fields.map(({ id, label }) => (
          <TextArea
            key={id}
            label={label}
            name={SUBMODULES + id}
            rows={2}
            placeholder="acme/library"
            defaultValue={saved
              .filter((one) => one.connection_id === id)
              .map((one) => one.repo)
              .join('\n')}
            hint="One repository on each line. Whoever can push to this app's repository, or change this app, can read everything in them. All other Git submodules must be public."
          />
        ))
      }}
    </Load>
  )
}
