import type { Server } from '../../api/schema'
import { Select } from '../../ui/fields'

type Props = { ways: Server[]; chosen?: string | null; error: unknown }

/** For a server in a network of its own. Not there if the team has no other server. */
export function Through({ ways, chosen, error }: Props) {
  if (ways.length === 0) return null
  return (
    <Select
      label="Connect through"
      name="via_id"
      defaultValue={chosen ?? ''}
      hint="For a server that only another one reaches. Visitors still need their own way to it, such as a tunnel."
      error={error}
    >
      <option value="">Nothing, directly</option>
      {ways.map(({ id, name }) => (
        <option key={id} value={id}>
          {name}
        </option>
      ))}
    </Select>
  )
}
