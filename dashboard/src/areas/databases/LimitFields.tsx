import { useState } from 'react'
import { Field } from '../../ui'
import { Select, TextArea } from '../../ui/fields'
import type { Engine } from './data'
import { type Extra, extraIn, extrasOf, imageWith } from './extras'
import { type Limits, optionsText } from './form'
import { optionExample } from './words'

/** The fields here that show their own errors. The CPU limit has another name in the API. */
export const limitNames = ['memory_mb', 'image', 'options']

export function LimitFields(props: {
  now?: Limits
  engine: Engine | undefined
  version: string | undefined
  error: unknown
}) {
  const { now, engine, version, error } = props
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
      {version !== undefined && extrasOf(engine, version) ? (
        <Extras now={now?.image} version={version} error={error} />
      ) : (
        <OwnImage now={now?.image} error={error} />
      )}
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

function OwnImage({ now, error }: { now: string | undefined; error: unknown }) {
  return (
    <Field
      label="Own image"
      name="image"
      defaultValue={now}
      hint="Such as postgis/postgis:17-3.5. Empty means the official one."
      error={error}
    />
  )
}

/** Each choice is an image, so nobody has to know its name or keep it in step with the version. */
function Extras(props: { now: string | undefined; version: string; error: unknown }) {
  const { now, version, error } = props
  const [chosen, setChosen] = useState<Extra | 'own' | ''>(() =>
    now ? (extraIn(now, version) ?? 'own') : '',
  )
  const own = chosen === 'own'
  return (
    <>
      <Select
        label="Extras"
        // With an own image, the field below has this name.
        name={own ? undefined : 'image'}
        value={own || !chosen ? chosen : imageWith(chosen, version)}
        onChange={({ target }) =>
          setChosen(target.value === 'own' ? 'own' : (extraIn(target.value, version) ?? ''))
        }
        hint="To use one, also run CREATE EXTENSION vector or postgis once in the database."
        error={own ? undefined : error}
      >
        <option value="">None</option>
        <option value={imageWith('pgvector', version)}>Vector search (pgvector)</option>
        <option value={imageWith('postgis', version)}>
          Maps and places (PostGIS, not for ARM servers)
        </option>
        <option value="own">Own image</option>
      </Select>
      {own && <OwnImage now={now} error={error} />}
    </>
  )
}
