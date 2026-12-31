import { Field } from '../../ui'
import { TextArea } from '../../ui/fields'
import type { Engine } from './data'
import { type Limits, optionsText } from './form'
import { optionExample } from './words'

/** The fields here that show their own errors. The CPU limit has another name in the API. */
export const limitNames = ['memory_mb', 'image', 'options']

export function LimitFields(props: { now?: Limits; engine: Engine | undefined; error: unknown }) {
  const { now, engine, error } = props
  const cores = now?.cpu_milli === undefined ? undefined : now.cpu_milli / 1000
  return (
    <>
      <Field
        label="Memory limit in MB"
        name="memory_mb"
        type="number"
        min={engine?.least_memory_mb ?? 64}
        step={1}
        defaultValue={now?.memory_mb}
        hint="Empty means 1024."
        error={error}
      />
      <Field
        label="CPU limit in cores"
        name="cores"
        type="number"
        min={0.01}
        step={0.01}
        defaultValue={cores}
        hint="Such as 0.5. Empty means no limit."
      />
      <Field
        label="Own image"
        name="image"
        defaultValue={now?.image}
        hint="Such as postgis/postgis:17-3.5. Empty means the official one."
        error={error}
      />
      {engine?.has_options && (
        <TextArea
          label={`Settings of ${engine.name}`}
          name="options"
          defaultValue={optionsText(now?.options)}
          placeholder={optionExample(engine.id)}
          hint="One on each line, as name = value. No passwords: everyone who can see this database sees them."
          error={error}
        />
      )}
    </>
  )
}
