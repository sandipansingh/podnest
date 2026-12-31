import { ChevronDown } from 'lucide-react'
import { type ComponentProps, type ReactNode, useId } from 'react'
import { ApiError } from '../api/client'

/** The look of everything that takes text or a choice. */
export const box =
  'w-full rounded-md border border-line-strong/80 bg-page px-3 transition-colors placeholder:text-asleep/60 hover:border-line-strong focus:border-muted focus:outline-2 focus:outline-offset-0 focus:outline-text/15 disabled:opacity-60'

/** `ref={focus}` for the first field of a form that a click has opened. */
export const focus = (element: HTMLElement | null) => element?.focus()

type Shared = { label: string; hint?: ReactNode; error?: unknown }

/** The label and note around a control. An error of the API is shown if it names this field. */
function Around(props: Shared & { name?: string; children: (common: object) => ReactNode }) {
  const id = useId()
  const { error, name, hint } = props
  const problem = error instanceof ApiError && error.field === name ? error.message : undefined
  const note = problem ?? hint
  return (
    <div className="flex flex-col gap-2">
      <label htmlFor={id} className="font-medium">
        {props.label}
      </label>
      {props.children({
        id,
        name,
        'aria-invalid': problem !== undefined,
        'aria-describedby': note ? `${id}-note` : undefined,
      })}
      {note && (
        <p id={`${id}-note`} className={problem ? 'text-failed' : 'text-muted'}>
          {note}
        </p>
      )}
    </div>
  )
}

export function Select({ label, hint, error, name, ...props }: ComponentProps<'select'> & Shared) {
  return (
    <Around label={label} hint={hint} error={error} name={name}>
      {(common) => (
        <div className="relative">
          <select className={`h-10 appearance-none truncate pr-9 ${box}`} {...common} {...props} />
          <ChevronDown
            size={16}
            aria-hidden="true"
            className="pointer-events-none absolute top-3 right-3 text-muted"
          />
        </div>
      )}
    </Around>
  )
}

export function TextArea({
  label,
  hint,
  error,
  name,
  ...props
}: ComponentProps<'textarea'> & Shared) {
  return (
    <Around label={label} hint={hint} error={error} name={name}>
      {(common) => (
        <textarea
          rows={4}
          spellCheck={false}
          autoCapitalize="none"
          autoComplete="off"
          className={`py-2 font-mono ${box}`}
          {...common}
          {...props}
        />
      )}
    </Around>
  )
}

/** A box to tick, or with `type="radio"` one choice of several. */
export function Check({
  label,
  hint,
  type = 'checkbox',
  ...props
}: ComponentProps<'input'> & { label: string; hint?: string }) {
  const id = useId()
  return (
    <div className="flex items-start gap-2">
      <input
        id={id}
        type={type}
        aria-describedby={hint ? `${id}-note` : undefined}
        className="mt-1 accent-button"
        {...props}
      />
      <div>
        <label htmlFor={id}>{label}</label>
        {hint && (
          <p id={`${id}-note`} className="text-muted">
            {hint}
          </p>
        )}
      </div>
    </div>
  )
}
