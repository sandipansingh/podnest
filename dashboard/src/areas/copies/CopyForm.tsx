import { Field } from '../../ui'
import { Confirm } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { ServerChoice } from '../projects/ServerChoice'
import { FormWindow } from '../teams/parts'
import { useLookFirst } from './data'
import { Warnings } from './Warnings'

export type NewCopy = { name: string; environment_id?: string; server_id?: string }

type Props = {
  /** What is copied, such as `project`. */
  kind: string
  /** The name of the original. */
  name: string
  /** Where the copy can go, if there is a choice. */
  places?: { id: string; label: string }[]
  place?: string
  /** Where the original runs, if the copy can go to another server. */
  server?: { teamId: string; first: string }
  send: (body: NewCopy, query: { plan?: boolean }) => Promise<{ data?: unknown }>
  done: (id: string, body: NewCopy) => Promise<unknown>
  close: () => void
}

/** Asks for the name of the copy, shows what is left out, and only then copies. */
export function CopyForm({ kind, name, places, place, server, send, done, close }: Props) {
  const copy = useLookFirst({ send, done, text: (body) => `${body.name} was created.` })
  return (
    <>
      <FormWindow
        title={`Copy ${name}`}
        action={`Copy ${kind}`}
        pending={copy.looking}
        error={copy.problem}
        fields={['name', ...(places ? ['environment_id'] : []), ...(server ? ['server_id'] : [])]}
        send={(form) => {
          const environment_id = form.get('environment_id')
          const server_id = form.get('server_id')
          copy.look({
            name: String(form.get('name')),
            ...(environment_id && { environment_id: String(environment_id) }),
            ...(server_id && { server_id: String(server_id) }),
          })
        }}
        close={close}
      >
        <Field
          ref={focus}
          label="Name of the copy"
          name="name"
          required
          defaultValue={`${name} copy`}
          error={copy.problem}
        />
        {places && (
          <Select
            label="Environment"
            name="environment_id"
            defaultValue={place}
            error={copy.problem}
          >
            {places.map(({ id, label }) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </Select>
        )}
        {server && <ServerChoice {...server} error={copy.problem} />}
      </FormWindow>
      {copy.seen && (
        <Confirm
          title={`Copy ${name} to ${copy.seen.body.name}?`}
          action="Create the copy"
          pending={copy.changing}
          error={copy.changeProblem}
          onConfirm={copy.confirm}
          close={copy.close}
        >
          <Warnings answer={copy.seen.answer} />
        </Confirm>
      )}
    </>
  )
}
