import { ChevronDown } from 'lucide-react'

/** The look of what stands in the row over a log. */
export const control =
  'h-9 rounded-md border border-line-strong/80 bg-page transition-colors hover:border-line-strong'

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
    <div className="relative max-w-48">
      <select
        aria-label={props.label}
        value={props.value === null ? '' : `=${props.value}`}
        onChange={({ target }) =>
          props.onChoose(target.value === '' ? null : target.value.slice(1))
        }
        className={`w-full cursor-pointer appearance-none truncate pr-9 pl-3 font-medium ${control}`}
      >
        <option value="">{props.all}</option>
        {props.options.map(([value, text]) => (
          <option key={value} value={`=${value}`}>
            {text}
          </option>
        ))}
      </select>
      <ChevronDown
        size={16}
        className="pointer-events-none absolute top-1/2 right-3 -translate-y-1/2 text-muted"
      />
    </div>
  )
}
