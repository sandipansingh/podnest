import type { ReactNode } from 'react'
import { Button, Panel, Problem, type Strong } from '../../ui'
import { CopyButton } from '../../ui/Copy'
import { type Look, Status } from '../../ui/Status'
import { Window } from '../../ui/Window'
import { troubleOf } from '../projects/words'
import type { Database, State } from './data'

const states: Record<State, [word: string, look: Look]> = {
  starting: ['Starting', 'building'],
  downloading: ['Downloading', 'building'],
  updating: ['Updating', 'building'],
  running: ['Running', 'live'],
  stopped: ['Stopped', 'asleep'],
  failed: ['Failed', 'failed'],
}

export function StateLabel({ of }: { of: Database }) {
  const { state } = of.database
  const [word, look] = states[state]
  const trouble = troubleOf(state !== 'stopped', of)
  if (trouble) return <Status look={trouble.look}>{trouble.word}</Status>
  return <Status look={look}>{word}</Status>
}

/** What something is on the left, and the button for it at the right. */
export function Line({ children, action }: { children: ReactNode; action?: ReactNode }) {
  return (
    <Panel>
      <div className="flex flex-wrap items-center justify-between gap-x-8 gap-y-4">
        <div className="flex max-w-3xl min-w-0 flex-col gap-1">{children}</div>
        {action}
      </div>
    </Panel>
  )
}

/** Values to copy, such as an address. Leaves out the empty ones. */
export function Values({
  of,
}: {
  of: [name: string, value: string | number | null | undefined][]
}) {
  return (
    <dl className="flex w-full flex-col gap-4">
      {of
        .filter(([, value]) => value !== null && value !== undefined && value !== '')
        .map(([name, value]) => (
          <div
            key={name}
            className="grid items-center gap-x-6 gap-y-2 md:grid-cols-[minmax(8rem,1fr)_minmax(0,3fr)]"
          >
            <dt className="font-medium">{name}</dt>
            <dd className="flex min-h-10 min-w-0 items-center justify-between gap-3 rounded-md border border-line-strong/60 bg-page py-1 pr-1 pl-3">
              <span className="min-w-0 font-mono text-[13px] break-all select-all">{value}</span>
              <CopyButton text={String(value)} label={name} className="h-8 py-0" />
            </dd>
          </div>
        ))}
    </dl>
  )
}

/** A window with a form, for a change that needs a few words from a person. */
export function Ask(props: {
  /** Names the exact item, such as `Change the password of Shop DB?` */
  title: string
  /** The button that does it. */
  action: string
  look?: Strong
  pending: boolean
  error: unknown
  /** The names of its fields, which show their own problems. */
  fields: string[]
  submit: (form: FormData) => void
  close: () => void
  children: ReactNode
}) {
  return (
    <Window title={props.title} close={props.close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          props.submit(new FormData(event.currentTarget))
        }}
      >
        {props.children}
        <Problem error={props.error} fields={props.fields} />
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={props.close}>
            Cancel
          </Button>
          <Button look={props.look} type="submit" disabled={props.pending}>
            {props.action}
          </Button>
        </div>
      </form>
    </Window>
  )
}

/** It is there only once, so it must not appear below the end of the screen. */
const show = (element: HTMLElement | null) => element?.scrollIntoView({ block: 'center' })

/** What a change answers about a password. All of it can only be seen this once. */
type Once = { password?: string | null; connection_url?: string | null }

export const hasSecret = (made: Once) => Boolean(made.password || made.connection_url)

export function OnlyOnce({ made, children }: { made: Once; children?: ReactNode }) {
  return (
    <Panel>
      <output ref={show} className="flex w-full flex-col items-start gap-4">
        <p>Copy this now. Podnest does not show it again.</p>
        <Values
          of={[
            ['Password', made.password],
            ['Address for apps', made.connection_url],
          ]}
        />
        {children}
      </output>
    </Panel>
  )
}

/** What a change says when a person has to approve it first. */
export function Waits() {
  return (
    <Panel>
      <output>This waits for approval. Nothing has changed yet.</output>
    </Panel>
  )
}
