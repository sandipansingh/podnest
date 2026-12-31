import type { ProviderField } from '../../api/schema'
import { Field } from '../../ui'
import { Check } from '../../ui/fields'
import type { Values } from './form'

type Props = {
  fields: ProviderField[]
  values: Values
  change: (values: Values) => void
  error: unknown
  /** The secret fields that have a saved value. */
  saved?: string[]
  /** The saved secrets do not count any more and must be typed again. */
  again?: boolean
}

/** The fields that a provider needs, as `GET /providers` describes them. */
export function ProviderFields({ fields, values, change, error, saved = [], again }: Props) {
  return fields.map((field) => {
    const { id, help, secret } = field
    const kept = secret && saved.includes(id)
    const removed = values[id] === null
    const set = (value: string | null) => change({ ...values, [id]: value })
    const hint = kept
      ? `Saved, and never shown again. ${again ? 'Fill it in again, because another field changed.' : 'Leave it empty to keep it.'}`
      : help
    return (
      <div key={id} className="flex flex-col gap-2">
        <Field
          label={field.required ? field.name : `${field.name} (optional)`}
          name={id}
          type={secret ? 'password' : 'text'}
          autoComplete={secret ? 'new-password' : 'off'}
          autoCapitalize="none"
          spellCheck={false}
          required={kept ? again && !removed : field.required}
          disabled={removed}
          hint={hint}
          value={values[id] ?? ''}
          onChange={(event) => set(event.target.value)}
          error={error}
        />
        {kept && !field.required && (
          <Check
            label={`Remove the saved ${field.name}`}
            checked={removed}
            onChange={(event) => set(event.target.checked ? null : '')}
          />
        )}
      </div>
    )
  })
}
