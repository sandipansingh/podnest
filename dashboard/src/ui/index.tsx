import type { UseQueryResult } from '@tanstack/react-query'
import { type ComponentProps, type ReactNode, useEffect, useId } from 'react'
import { ApiError, codeOf } from '../api/client'

type ButtonProps = ComponentProps<'button'> & { look?: 'main' | 'plain' }

export function Button({ look = 'main', className = '', ...props }: ButtonProps) {
  const looks = {
    main: 'bg-button text-button-text',
    plain: 'border border-line-strong',
  }
  return (
    <button
      type="button"
      className={`cursor-pointer rounded-sm px-3 py-1.5 font-medium disabled:cursor-default disabled:opacity-50 ${looks[look]} ${className}`}
      {...props}
    />
  )
}

type FieldProps = ComponentProps<'input'> & { label: string; hint?: string; error?: unknown }

/** A text field. An error of the API is shown here if it names this field. */
export function Field({ label, hint, error, name, ...props }: FieldProps) {
  const id = useId()
  const problem = error instanceof ApiError && error.field === name ? error.message : undefined
  const note = problem ?? hint
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        name={name}
        aria-invalid={problem !== undefined}
        aria-describedby={note ? `${id}-note` : undefined}
        className="rounded-sm border border-line-strong bg-panel px-3 py-1.5"
        {...props}
      />
      {note && (
        <p id={`${id}-note`} className={problem ? 'text-failed' : 'text-muted'}>
          {note}
        </p>
      )}
    </div>
  )
}

/** Shows what went wrong, unless a `Field` with one of these names already does. */
export function Problem({ error, fields = [] }: { error: unknown; fields?: string[] }) {
  if (!error) return null
  if (error instanceof ApiError && error.field && fields.includes(error.field)) return null
  const message = error instanceof Error ? error.message : 'Something went wrong.'
  return (
    <p role="alert" className="rounded-sm bg-failed-bg px-3 py-2 text-failed">
      {message}
    </p>
  )
}

export function Panel({ children }: { children: ReactNode }) {
  return <div className="rounded-md border border-line bg-panel p-6">{children}</div>
}

/** For a screen or a part of one that the server cannot do yet. */
export function Planned() {
  return (
    <Panel>
      <p className="font-medium">Planned</p>
      <p className="text-muted">This part of Podnest is not built yet.</p>
    </Panel>
  )
}

/** Shows data when it is there, and otherwise that it loads, is planned, or failed. */
export function Load<T>(props: { query: UseQueryResult<T>; children: (data: T) => ReactNode }) {
  const { data, error, isPending, refetch } = props.query
  if (data !== undefined) return props.children(data)
  if (isPending) return <p className="text-muted">Loading…</p>
  if (codeOf(error) === 'not_built_yet') return <Planned />
  return (
    <div className="flex flex-col items-start gap-3">
      <Problem error={error} />
      <Button look="plain" onClick={() => refetch()}>
        Try again
      </Button>
    </div>
  )
}

/** The frame of one screen. */
export function Screen(props: { title: string; actions?: ReactNode; children: ReactNode }) {
  useEffect(() => {
    document.title = `${props.title} · Podnest`
  }, [props.title])
  return (
    <div className="flex flex-col gap-6">
      <div className="flex min-h-9 items-center justify-between gap-4">
        <h1 className="text-xl font-medium">{props.title}</h1>
        {props.actions}
      </div>
      {props.children}
    </div>
  )
}

export function Empty({ children }: { children: ReactNode }) {
  return (
    <Panel>
      <p className="text-muted">{children}</p>
    </Panel>
  )
}
