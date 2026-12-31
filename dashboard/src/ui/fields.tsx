import { type ComponentProps, type ReactNode, useId } from 'react'
import { ApiError } from '../api/client'

const box = 'rounded-sm border border-line-strong bg-page px-3 py-1.5 disabled:opacity-60'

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
    <div className="flex flex-col gap-1">
      <label htmlFor={id}>{props.label}</label>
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
      {(common) => <select className={`h-10 ${box}`} {...common} {...props} />}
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
          className={`${box} font-mono`}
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
