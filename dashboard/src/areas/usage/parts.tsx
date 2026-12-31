import { Gauge } from 'lucide-react'
import { Button, Problem } from '../../ui'
import { useSwitchOn } from './data'
import { type Hours, TIMES } from './usage'

type PickProps<Id> = {
  label: string
  choices: readonly { id: Id; title: string }[]
  chosen: Id
  choose: (id: Id) => void
}

/** A few small buttons, one of them chosen. */
export function Pick<Id extends string | number>(props: PickProps<Id>) {
  return (
    <fieldset className="flex gap-1">
      <legend className="sr-only">{props.label}</legend>
      {props.choices.map(({ id, title }) => (
        <button
          key={id}
          type="button"
          aria-pressed={id === props.chosen}
          className={`h-8 cursor-pointer rounded-md border px-3 font-medium transition-colors max-sm:px-2.5 ${id === props.chosen ? 'border-line-strong bg-selected' : 'border-transparent text-muted hover:text-text'}`}
          onClick={() => props.choose(id)}
        >
          {title}
        </button>
      ))}
    </fieldset>
  )
}

export const PickTime = (props: { hours: Hours; choose: (hours: Hours) => void }) => (
  <Pick
    label="How far back"
    choices={TIMES.map(({ hours, title }) => ({ id: hours, title }))}
    chosen={props.hours}
    choose={props.choose}
  />
)

/** What stands in place of numbers, or above old ones: why there are no new ones. */
export function Measuring({ on, some }: { on: boolean; some: boolean }) {
  const turnOn = useSwitchOn()
  if (on && some) return null
  return (
    <div className="flex flex-col gap-3 rounded-lg border border-line bg-raised px-5 py-4 shadow-card">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-3">
        <Gauge size={18} className="shrink-0 text-muted" />
        <div className="min-w-0 flex-1 basis-60">
          <p className="font-medium">{on ? 'No numbers yet' : 'Usage is not measured'}</p>
          <p className="text-muted">
            {on
              ? 'Podnest measures once a minute, while it runs. The first numbers need two minutes.'
              : turnOn
                ? 'It is switched off for all of Podnest, because it costs a little work. The same switch also checks your sites.'
                : 'It is switched off for all of Podnest. Somebody who manages Podnest can switch it on.'}
          </p>
        </div>
        {!on && turnOn && (
          <Button look="go" disabled={turnOn.busy} onClick={turnOn.run}>
            Switch on
          </Button>
        )}
      </div>
      <Problem error={turnOn?.error} />
    </div>
  )
}
