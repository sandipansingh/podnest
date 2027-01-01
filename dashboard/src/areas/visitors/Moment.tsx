import { DayField } from '../../ui/DayField'
import { box } from '../../ui/fields'

/** A day with a time. Without a time, the whole day counts. */
export function Moment(props: {
  label: string
  /** Such as `2026-12-31T10:00`, or empty. */
  value: string
  usual: string
  min?: string
  max?: string
  change: (value: string) => void
}) {
  const { label, value, usual, min, max, change } = props
  const [day = '', time = usual] = value.split('T')
  return (
    <div className="flex min-w-72 flex-1 items-center gap-2 max-md:min-w-full">
      <span aria-hidden="true" className="w-10 shrink-0 text-muted">
        {label}
      </span>
      <DayField
        label={label}
        value={day}
        min={min?.slice(0, 10)}
        max={max?.slice(0, 10)}
        choose={(chosen) => change(chosen && `${chosen}T${time}`)}
      />
      <div className="w-32 shrink-0">
        <input
          type="time"
          aria-label={`${label}, time`}
          value={day && time}
          disabled={!day}
          onChange={(event) => change(`${day}T${event.target.value || usual}`)}
          className={`h-9 scheme-dark ${box}`}
        />
      </div>
    </div>
  )
}
