import { ChevronDown, type LucideIcon } from 'lucide-react'
import { type ComponentProps, type FormEvent, type ReactNode, useId, useState } from 'react'
import type { Team } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { useNow } from '../../ui/now'
import { List } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { Window } from '../../ui/Window'
import { inWords, verbInWords, things } from './permissions'
import { when } from './when'

export { List, Section }

/** The logo of a team, or its first letter. */
export function TeamTile({ team, large }: { team: Team; large?: boolean }) {
  if (!team.logo) return <Tile name={team.name} size={large ? 'large' : 'small'} />
  return (
    <span
      className={`grid shrink-0 place-items-center overflow-hidden border border-line-strong/60 bg-selected ${large ? 'size-12 rounded-lg p-1.5' : 'size-8 rounded-md p-1'}`}
    >
      <img src={team.logo} alt="" className="size-full object-contain" />
    </span>
  )
}

/** People and what acts for them are round, everything else is a `Tile`. */
export function Face(props: { name?: string; icon?: LucideIcon; large?: boolean }) {
  const { name, icon: Icon, large } = props
  return (
    <span
      aria-hidden="true"
      className={`grid shrink-0 place-items-center rounded-full border border-line-strong/60 bg-selected font-semibold ${large ? 'size-12 text-base' : 'size-8 text-[13px]'}`}
    >
      {Icon ? <Icon size={15} className="text-muted" /> : initials(name ?? '')}
    </span>
  )
}

function initials(name: string) {
  const [first = '?', ...others] = name.split(/\s+/).filter(Boolean)
  const last = others.at(-1) ?? ''
  return [first, last]
    .map((word) => [...word][0] ?? '')
    .join('')
    .toUpperCase()
}

/** The first cell of a table: a picture, the name, and a grey line below it. */
export function Named(props: { icon?: ReactNode; about?: ReactNode; children: ReactNode }) {
  return (
    <span className={`flex min-w-44 gap-3 ${props.about ? 'items-start' : 'items-center'}`}>
      {props.icon}
      <span className="min-w-0">
        <span className="block">{props.children}</span>
        {props.about && <span className="block font-normal text-muted">{props.about}</span>}
      </span>
    </span>
  )
}

/** A button of a table row. Its label says for which row it is. */
export function IconButton({
  icon: Icon,
  label,
  ...props
}: Omit<ComponentProps<typeof Button>, 'children'> & { icon: LucideIcon; label: string }) {
  return (
    <Button look="plain" aria-label={label} title={label} className="size-8 px-0" {...props}>
      <Icon size={15} />
    </Button>
  )
}

/** A small choice in the row above a table. */
export function Filter({ label, ...props }: ComponentProps<'select'> & { label: string }) {
  return (
    <div className="relative max-w-full">
      <select
        aria-label={label}
        className="h-9 max-w-full appearance-none truncate rounded-sm border border-line bg-panel pr-8 pl-2.5"
        {...props}
      />
      <ChevronDown
        size={14}
        aria-hidden="true"
        className="pointer-events-none absolute top-2.75 right-2.5 text-muted"
      />
    </div>
  )
}

type FormWindowProps = {
  title: string
  /** The button that sends it. */
  action: string
  wide?: boolean
  pending: boolean
  error: unknown
  /** Those that show their own problem. */
  fields: string[]
  send: (form: FormData) => void
  close: () => void
  children: ReactNode
}

/** A form that opens over the page. */
export function FormWindow({ title, wide, close, ...props }: FormWindowProps) {
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    props.send(new FormData(event.currentTarget))
  }
  return (
    <Window title={title} wide={wide} close={close}>
      <form className="flex flex-col gap-4" onSubmit={submit}>
        {props.children}
        <Problem error={props.error} fields={props.fields} />
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={props.pending}>
            {props.action}
          </Button>
        </div>
      </form>
    </Window>
  )
}

/** What a role or a key may do, in a few words. `Rights` shows all of it. */
export function fewRights(permissions: string[]): string {
  if (permissions.length === 0) return 'Nothing'
  const words = permissions.map(inWords)
  const rest = words.length - 2
  return rest > 1 ? `${words.slice(0, 2).join(', ')} and ${rest} more` : words.join(', ')
}

/** Everything that a role or a key may do. */
export function Rights(props: { title: string; permissions: string[]; close: () => void }) {
  const { permissions } = props
  const known = things.flatMap(({ name, title }) => {
    const verbs = permissions.filter((one) => one.startsWith(`${name}.`))
    return verbs.length > 0 ? [{ name, title, verbs }] : []
  })
  const listed = new Set(known.flatMap((one) => one.verbs))
  const others = permissions.filter((one) => !listed.has(one))
  return (
    <Window title={props.title} close={props.close}>
      <div className="max-h-[60dvh] overflow-y-auto rounded-md border border-line">
        <ul className="divide-y divide-line">
          {others.map((one) => (
            <li key={one} className="px-4 py-2.5">
              {inWords(one)}
            </li>
          ))}
          {known.map(({ name, title, verbs }) => (
            <li key={name} className="flex justify-between gap-6 px-4 py-2.5">
              <span>{title}</span>
              <span className="text-right text-muted">
                {verbs.map((one) => verbInWords(one.slice(name.length + 1))).join(', ')}
              </span>
            </li>
          ))}
          {permissions.length === 0 && <li className="px-4 py-2.5">It can do nothing.</li>}
        </ul>
      </div>
      <Button look="plain" className="self-end" onClick={props.close}>
        Close
      </Button>
    </Window>
  )
}

/** Text to take along, such as an address for somebody else's settings page. */
export function Copy({ label, text }: { label: string; text: string }) {
  const [copied, setCopied] = useState<boolean>()
  const id = useId()
  // The browser refuses without https, and then people select the text themselves.
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text)
      setCopied(true)
    } catch {
      setCopied(false)
    }
  }
  return (
    <div className="flex flex-col gap-2">
      <label htmlFor={id} className="font-medium">
        {label}
      </label>
      <div className="flex gap-2">
        <input
          id={id}
          readOnly
          value={text}
          onFocus={(event) => event.currentTarget.select()}
          className="h-10 min-w-0 flex-1 rounded-md border border-line-strong/80 bg-page px-3 font-mono"
        />
        <Button look="plain" aria-label={`Copy: ${label}`} onClick={copy}>
          Copy
        </Button>
      </div>
      <output className="text-muted empty:hidden">
        {copied === true && 'Copied.'}
        {copied === false && 'Your browser did not allow it. Select the text and copy it.'}
      </output>
    </div>
  )
}

/** Something that is shown only once. It stays until the person closes it. */
export function OnlyOnce(props: {
  title: string
  label: string
  secret: string
  children: ReactNode
  close: () => void
}) {
  return (
    <Section title={props.title}>
      <div className="flex flex-col gap-4 rounded-lg border border-line-strong bg-raised p-5 shadow-card">
        {props.children}
        <Copy label={props.label} text={props.secret} />
        <Button look="plain" className="self-start" onClick={props.close}>
          I saved it
        </Button>
      </div>
    </Section>
  )
}

export const day = (at: number) =>
  new Date(at).toLocaleDateString(undefined, { dateStyle: 'medium' })

export const time = (at: number) =>
  new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })

/** `3 hours ago`, with the full date for who points at it. */
export function When({ at }: { at: number }) {
  const now = useNow()
  return (
    <time dateTime={new Date(at).toISOString()} title={time(at)} className="whitespace-nowrap">
      {when(at, now)}
    </time>
  )
}
