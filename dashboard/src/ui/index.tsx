import type { UseQueryResult } from '@tanstack/react-query'
import { Check, Eye, EyeOff, LoaderCircle } from 'lucide-react'
import { type ComponentProps, type ReactNode, useId, useState } from 'react'
import { ApiError, codeOf } from '../api/client'
import { useTitle } from './branding'
import { box } from './fields'
import { Suggest } from './Suggest'
import { BarActions, BarTitle } from './Trail'

/** What a button does, as its color. The solid ones are for the one button that does it. */
export type Strong = 'main' | 'danger' | 'warn' | 'go'
export type Look = Strong | 'plain' | 'quiet' | 'danger-soft' | 'warn-soft' | 'go-soft'

const solid = 'border border-transparent shadow-[inset_0_-1px_0_rgb(0_0_0/0.15)] hover:opacity-90'
const soft = 'border bg-raised'

const looks: Record<Look, string> = {
  main: `${solid} bg-button text-button-text`,
  danger: `${solid} bg-danger text-danger-text`,
  warn: `${solid} bg-warn text-warn-text`,
  go: `${solid} bg-go text-go-text`,
  'danger-soft': `${soft} border-failed/30 text-failed hover:border-failed/60 hover:bg-failed-bg`,
  'warn-soft': `${soft} border-building/30 text-building hover:border-building/60 hover:bg-building-bg`,
  'go-soft': `${soft} border-live/30 text-live hover:border-live/60 hover:bg-live-bg`,
  plain: 'border border-line-strong/70 bg-raised hover:border-line-strong hover:bg-selected',
  quiet: 'border border-transparent text-muted hover:bg-selected hover:text-text',
}

/** The look of a button, for a link that stands where a button would. */
export const buttonLook = (look: Look = 'main') =>
  `inline-flex cursor-pointer items-center justify-center gap-2 rounded-md px-3 py-1.5 font-medium transition motion-safe:active:scale-[0.97] disabled:cursor-default disabled:active:scale-100 disabled:opacity-50 ${looks[look]}`

/**
 * Give it the look of what it does:
 * - `danger` deletes or cannot be taken back, `warn` interrupts something that runs, `go` starts
 *   something. The same with `-soft` in rows, and wherever another button matters more.
 * - `main` for everything else that matters most on a page or in a window, `plain` for the rest.
 *
 * One solid button per page or window.
 */
export function Button({
  look,
  className = '',
  ...props
}: ComponentProps<'button'> & { look?: Look }) {
  const { onClick } = props
  return (
    <button
      type="button"
      className={`${buttonLook(look)} ${className}`}
      {...props}
      onClick={(event) => {
        // The second click of a double click would send a form twice, before it can be disabled.
        if (props.type === 'submit' && event.detail > 1) event.preventDefault()
        else onClick?.(event)
      }}
    />
  )
}

/** The button that sends a form. It turns while it waits, and answers with a green check. */
export function Submit(props: { pending: boolean; done?: boolean; children: ReactNode }) {
  const { pending, done, children } = props
  const Icon = done ? Check : pending ? LoaderCircle : undefined
  return (
    <Button
      type="submit"
      disabled={pending || done}
      className={`relative h-10 ${done ? 'bg-live! opacity-100!' : ''}`}
    >
      <span className={Icon && 'opacity-0'}>{children}</span>
      {Icon && (
        <Icon
          size={18}
          className={`absolute ${done ? 'motion-safe:animate-pop' : 'motion-safe:animate-spin'}`}
        />
      )}
    </Button>
  )
}

type FieldProps = ComponentProps<'input'> & {
  label: string
  hint?: string
  error?: unknown
  /** Names to choose from while typing, in our own list. Anything else can be typed too. */
  suggestions?: string[]
}

/** A text field. An error of the API is shown here if it names this field. */
export function Field({ label, hint, error, name, suggestions, ...props }: FieldProps) {
  const id = useId()
  const problem = error instanceof ApiError && error.field === name ? error.message : undefined
  const note = problem ?? hint
  const [shown, setShown] = useState(false)
  const secret = props.type === 'password'
  const all = {
    id,
    name,
    'aria-invalid': problem !== undefined,
    'aria-describedby': note ? `${id}-note` : undefined,
    className: `h-10 ${box} ${secret ? 'pr-11' : ''}`,
    ...props,
    ...(secret && shown && { type: 'text' }),
  }
  const input = suggestions ? <Suggest suggestions={suggestions} {...all} /> : <input {...all} />
  return (
    <div className="flex flex-col gap-2">
      <label htmlFor={id} className="font-medium">
        {label}
      </label>
      {secret ? (
        <div className="relative">
          {input}
          <button
            type="button"
            aria-label="Show the characters"
            aria-pressed={shown}
            className="absolute inset-y-0 right-0 grid w-10 cursor-pointer place-items-center text-muted hover:text-text"
            onClick={() => setShown(!shown)}
          >
            {shown ? <EyeOff size={16} /> : <Eye size={16} />}
          </button>
        </div>
      ) : (
        input
      )}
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
    <p
      role="alert"
      className="rounded-sm bg-failed-bg px-3 py-2 text-failed motion-safe:animate-rise"
    >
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
  if (isPending) return <p className="text-muted motion-safe:animate-late">Loading…</p>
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

type ScreenProps = {
  title: string
  /** Before the title, for a page of one thing. See `Tile`. */
  icon?: ReactNode
  /** Beside the title. */
  status?: ReactNode
  /** The grey line below the title: what it is, or its address. */
  about?: ReactNode
  /** Buttons at the right, one of them `main` at most. */
  actions?: ReactNode
  children: ReactNode
}

/** The frame of one screen. */
export function Screen(props: ScreenProps) {
  useTitle(props.title)
  return (
    <div className="screen flex flex-col gap-6">
      <BarTitle>{props.title}</BarTitle>
      <BarActions>{props.actions}</BarActions>
      <div className="flex items-center gap-4">
        {props.icon}
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <h1 className="text-xl leading-7 font-semibold wrap-anywhere">{props.title}</h1>
            {props.status}
          </div>
          {props.about && <div className="text-muted wrap-anywhere">{props.about}</div>}
        </div>
      </div>
      {props.children}
    </div>
  )
}

/** `action` is the button for what is missing. */
export function Empty({ children, action }: { children: ReactNode; action?: ReactNode }) {
  return (
    <Panel>
      <p className="text-muted">{children}</p>
      {action && <div className="mt-4">{action}</div>}
    </Panel>
  )
}
