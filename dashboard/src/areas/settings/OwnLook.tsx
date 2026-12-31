import { type ChangeEvent, useId, useState } from 'react'
import { ApiError } from '../../api/client'
import { Button, Field, Problem } from '../../ui'
import { useChangeSettings } from './data'
import { changesOf, COLORS, hardToSee, LOGO_KINDS, type Look, logoProblem, lookOf } from './look'

type Props = { values: Record<string, unknown>; mayEdit: boolean }

/** The own name, logo and colors of this install. */
export function OwnLook({ values, mayEdit }: Props) {
  const saved = lookOf(values)
  // New values from the server, for example after an undo, start the form again.
  return <LookForm key={JSON.stringify(saved)} saved={saved} mayEdit={mayEdit} />
}

function LookForm({ saved, mayEdit }: { saved: Look; mayEdit: boolean }) {
  const [look, setLook] = useState(saved)
  const save = useChangeSettings('The look was changed.')
  const { error } = save
  const changes = changesOf(saved, look)
  const none = Object.keys(changes).length === 0
  const own = lookOf({})
  const isOwn = Object.keys(changesOf(own, look)).length === 0
  const warnings = hardToSee(look.colors)
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.change(changes)
      }}
    >
      <fieldset disabled={!mayEdit} className="flex max-w-lg flex-col gap-4">
        <Field
          label="Name"
          name="name"
          hint="Shown instead of Podnest. Leave it empty to keep Podnest."
          value={look.name}
          onChange={(event) => setLook({ ...look, name: event.target.value })}
          error={error}
        />
        <LogoField
          logo={look.logo}
          mayEdit={mayEdit}
          error={error}
          choose={(logo) => setLook((now) => ({ ...now, logo }))}
        />
        {COLORS.map(({ name, label }) => (
          <Field
            key={name}
            label={label}
            name={name}
            type="color"
            className="h-9 w-16 rounded-sm border border-line-strong bg-panel p-1"
            value={look.colors[name]}
            onChange={(event) =>
              setLook({ ...look, colors: { ...look.colors, [name]: event.target.value } })
            }
          />
        ))}
        <output className="text-building empty:hidden">
          {warnings.map((warning) => (
            <p key={warning}>{warning}</p>
          ))}
        </output>
        <Problem error={error} fields={['name', 'logo']} />
        {mayEdit && (
          <div className="flex flex-wrap gap-2">
            <Button type="submit" disabled={none || save.isPending}>
              Save look
            </Button>
            {!isOwn && (
              <Button look="plain" onClick={() => setLook(own)}>
                Use Podnest’s own look
              </Button>
            )}
          </div>
        )}
      </fieldset>
    </form>
  )
}

type LogoProps = {
  logo: string | null
  mayEdit: boolean
  error: unknown
  choose: (logo: string | null) => void
}

function LogoField({ logo, mayEdit, error, choose }: LogoProps) {
  const id = useId()
  const [problem, setProblem] = useState<string>()
  const refused = error instanceof ApiError && error.field === 'logo' ? error.message : undefined
  const wrong = problem ?? refused

  const read = async (event: ChangeEvent<HTMLInputElement>) => {
    const input = event.target
    const file = input.files?.[0]
    if (!file) return
    const found = logoProblem(file)
    setProblem(found)
    if (!found) {
      try {
        choose(await dataAddress(file))
      } catch {
        setProblem('This file could not be read.')
      }
    }
    // So that the same file can be chosen again.
    input.value = ''
  }

  return (
    <div className="flex flex-col items-start gap-1">
      <label htmlFor={id}>Logo</label>
      {logo && <img src={logo} alt="Your logo" className="my-1 h-8 max-w-56 object-contain" />}
      {mayEdit && (
        <div className="flex flex-wrap items-center gap-2">
          <input
            id={id}
            type="file"
            accept={LOGO_KINDS.join()}
            onChange={read}
            aria-invalid={wrong !== undefined}
            aria-describedby={`${id}-note`}
            className="max-w-full file:mr-3 file:cursor-pointer file:rounded-sm file:border file:border-solid file:border-line-strong file:px-3 file:py-1.5 file:font-medium"
          />
          {logo && (
            <Button look="plain" onClick={() => choose(null)}>
              Remove logo
            </Button>
          )}
        </div>
      )}
      <p id={`${id}-note`} className={wrong ? 'text-failed' : 'text-muted'}>
        {wrong ?? 'A PNG, JPEG or WebP picture up to 256 KB. It is shown on black.'}
      </p>
    </div>
  )
}

const dataAddress = (file: File) =>
  new Promise<string>((done, failed) => {
    const reader = new FileReader()
    reader.addEventListener('load', () => done(String(reader.result)))
    reader.addEventListener('error', () => failed(reader.error))
    reader.readAsDataURL(file)
  })
