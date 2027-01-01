import { useState } from 'react'
import { allows, type Place, type Role } from '../../api/access'
import { api } from '../../api/client'
import { ApiError } from '../../api/client'
import { Check, TextArea } from '../../ui/fields'
import { holds, things, toggle, verbInWords } from './permissions'

type PickerProps = {
  value: string[]
  onChange: (permissions: string[]) => void
  /** Where they will count. Only what the person has there can be given. */
  place: Place
  error: unknown
}

/** Boxes for what a role or a key may do. */
export function PermissionPicker({ value, onChange, place, error }: PickerProps) {
  const mine: Role[] = api.useQuery('get', '/me').data?.teams ?? []
  const wrong = error instanceof ApiError && error.field === 'permissions'

  const box = (permission: string, label: string) => {
    const own = value.includes(permission)
    // Ticked because of a wider one. It can only be taken away there.
    const covered = !own && holds(value, permission)
    return (
      <Check
        key={permission}
        label={label}
        checked={own || covered}
        disabled={covered || (!own && !allows(mine, permission, place))}
        onChange={() => onChange(toggle(value, permission))}
      />
    )
  }
  return (
    <fieldset className="flex flex-col gap-4">
      <legend className="mb-1 font-medium">What it may do</legend>
      {wrong && (
        <p role="alert" className="text-failed">
          {error.message}
        </p>
      )}
      <p className="text-muted">
        You can only give what you may do yourself. Reading never shows secret values.
      </p>
      <div className="flex flex-wrap gap-x-6 gap-y-2">
        {box('*.read', 'Read everything')}
        {box('*', 'Everything')}
      </div>
      <div className="divide-y divide-line rounded-md border border-line bg-page">
        {things.map((thing) => (
          <fieldset key={thing.name} className="px-4 py-3">
            <legend className="float-left w-full pb-1 font-medium md:w-36 md:pb-0">
              {thing.title}
            </legend>
            <div className="flex flex-wrap gap-x-4 gap-y-2 max-md:clear-left">
              {thing.verbs.map((verb) =>
                box(`${thing.name}.${verb}`, verbInWords(verb, thing.name)),
              )}
              {thing.verbs.length > 1 && box(`${thing.name}.*`, verbInWords('*', thing.name))}
            </div>
          </fieldset>
        ))}
      </div>
      <Others value={value} onChange={onChange} />
    </fieldset>
  )
}

const offered = new Set(
  things.flatMap((thing) => ['*', ...thing.verbs].map((verb) => `${thing.name}.${verb}`)),
)
const isOther = (permission: string) =>
  permission !== '*' && permission !== '*.read' && !offered.has(permission)

/** Permissions without a box, such as those of a newer part of Podnest. */
function Others({ value, onChange }: Pick<PickerProps, 'value' | 'onChange'>) {
  const [text, setText] = useState(value.filter(isOther).join('\n'))
  return (
    <TextArea
      label="Other permissions"
      hint="For those without a box, one in each line. Most people leave this empty."
      rows={2}
      value={text}
      onChange={(event) => {
        setText(event.target.value)
        const typed = event.target.value.split(/\s+/).filter(Boolean)
        onChange([...new Set([...value.filter((one) => !isOther(one)), ...typed])].toSorted())
      }}
    />
  )
}
