import { Button, Field, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { useLookFirst } from './data'
import { Warnings } from './Warnings'

export type NewCopy = { name: string; environment_id?: string }

type Props = {
  /** What is copied, such as `project`. */
  kind: string
  /** The name of the original. */
  name: string
  /** Where the copy can go, if there is a choice. */
  places?: { id: string; label: string }[]
  place?: string
  send: (body: NewCopy, query: { plan?: boolean }) => Promise<{ data?: unknown }>
  done: (id: string, body: NewCopy) => Promise<unknown>
  close: () => void
}

/** Asks for the name of the copy, shows what is left out, and only then copies. */
export function CopyForm({ kind, name, places, place, send, done, close }: Props) {
  const copy = useLookFirst({ send, done, text: (body) => `${body.name} was created.` })
  const fields = ['name', 'environment_id']
  return (
    <form
      aria-label={`Copy ${name}`}
      className="flex w-full max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        const environment_id = form.get('environment_id')
        copy.look({
          name: String(form.get('name')),
          ...(environment_id && { environment_id: String(environment_id) }),
        })
      }}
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
        <Select label="Environment" name="environment_id" defaultValue={place} error={copy.problem}>
          {places.map(({ id, label }) => (
            <option key={id} value={id}>
              {label}
            </option>
          ))}
        </Select>
      )}
      <Problem error={copy.problem} fields={places ? fields : ['name']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={copy.looking}>
          Copy {kind}
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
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
    </form>
  )
}
