import { Field } from '../../ui'
import type { Limits } from './form'

/** The fields here that show their own errors. The CPU limit has another name in the API. */
export const limitNames = ['memory_mb', 'image']

export function LimitFields(props: { now?: Limits; least?: number; error: unknown }) {
  const { now, least = 64, error } = props
  const cores = now?.cpu_milli === undefined ? undefined : now.cpu_milli / 1000
  return (
    <>
      <Field
        label="Memory limit in MB"
        name="memory_mb"
        type="number"
        min={least}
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
    </>
  )
}
