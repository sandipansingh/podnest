import { type ComponentProps, useId } from 'react'

/** A choice from a list, next to the text fields of `ui`. */
export function Pick({
  label,
  hint,
  ...props
}: ComponentProps<'select'> & { label: string; hint?: string }) {
  const id = useId()
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id}>{label}</label>
      <select
        id={id}
        aria-describedby={hint ? `${id}-note` : undefined}
        className="rounded-sm border border-line-strong bg-panel px-3 py-1.5"
        {...props}
      />
      {hint && (
        <p id={`${id}-note`} className="text-muted">
          {hint}
        </p>
      )}
    </div>
  )
}
