import { Dropdown } from '../../ui/Dropdown'

/** The look of what stands in the row over a log. */
export const control =
  'h-9 rounded-md border border-line-strong/80 bg-page transition-colors group-hover/dropdown:border-line-strong hover:border-line-strong'

/** A filter over a log. */
export function Choice(props: {
  label: string
  /** The choice for "no filter". */
  all: string
  value: string | null
  options: [value: string, text: string][]
  onChoose: (value: string | null) => void
}) {
  return (
    <Dropdown
      place="max-w-48"
      aria-label={props.label}
      value={props.value === null ? '' : `=${props.value}`}
      onChange={({ target }) => props.onChoose(target.value === '' ? null : target.value.slice(1))}
      className={`pl-3 font-medium ${control}`}
    >
      <option value="">{props.all}</option>
      {props.options.map(([value, text]) => (
        <option key={value} value={`=${value}`}>
          {text}
        </option>
      ))}
    </Dropdown>
  )
}
