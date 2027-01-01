import { ImageUp, RotateCcw } from 'lucide-react'
import { type ChangeEvent, type CSSProperties, useId, useRef, useState } from 'react'
import ownLogo from '../../../design/logo/logo-white.svg'
import { ApiError } from '../../api/client'
import { Button, Field, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import type { useChangeSettings } from './data'
import { changesOf, COLORS, hardToSee, LOGO_KINDS, type Look, logoProblem, lookOf } from './look'

const FORM = 'own-look'
const own = lookOf({})
const isSame = (one: Look, other: Look) => Object.keys(changesOf(one, other)).length === 0

/** The page's main button. It stands in the bar on top, outside of the form. */
export function SaveLook(props: { saved: Look; look: Look; pending: boolean }) {
  return (
    <Button type="submit" form={FORM} disabled={isSame(props.saved, props.look) || props.pending}>
      Save look
    </Button>
  )
}

type Props = {
  saved: Look
  look: Look
  change: (next: (now: Look) => Look) => void
  save: ReturnType<typeof useChangeSettings>
  mayEdit: boolean
}

/** The own name, logo and colors of this install, with a picture of how they look. */
export function LookForm({ saved, look, change, save, mayEdit }: Props) {
  const { error } = save
  const warnings = hardToSee(look.colors)
  return (
    <Section
      title="Name, logo and colors"
      about="What people see in the menu, on the sign-in page and in the browser tab."
      actions={
        mayEdit &&
        !isSame(own, look) && (
          <Button look="plain" onClick={() => change(() => own)}>
            <RotateCcw size={16} />
            Use Podnest’s own look
          </Button>
        )
      }
    >
      <div className="grid overflow-hidden rounded-lg border border-line bg-panel shadow-card lg:grid-cols-2">
        <form
          id={FORM}
          className="p-6 max-md:p-5"
          onSubmit={(event) => {
            event.preventDefault()
            save.change(changesOf(saved, look))
          }}
        >
          <fieldset disabled={!mayEdit} className="flex max-w-[30rem] flex-col gap-6">
            <Field
              label="Name"
              name="name"
              placeholder="Podnest"
              hint="Leave it empty to keep Podnest."
              value={look.name}
              onChange={(event) => {
                const name = event.target.value
                change((now) => ({ ...now, name }))
              }}
              error={error}
            />
            <LogoField
              logo={look.logo}
              mayEdit={mayEdit}
              error={error}
              choose={(logo) => change((now) => ({ ...now, logo }))}
            />
            <fieldset className="flex flex-col gap-2">
              <legend className="mb-2 font-medium">Colors</legend>
              <div className="divide-y divide-line rounded-md border border-line bg-raised">
                {COLORS.map(({ name, label }) => (
                  <Color
                    key={name}
                    label={label}
                    color={look.colors[name]}
                    choose={(color) =>
                      change((now) => ({ ...now, colors: { ...now.colors, [name]: color } }))
                    }
                  />
                ))}
              </div>
              <output className="text-building empty:hidden">
                {warnings.map((warning) => (
                  <p key={warning}>{warning}</p>
                ))}
              </output>
            </fieldset>
            <Problem error={error} fields={['name', 'logo']} />
          </fieldset>
        </form>
        <Preview look={look} />
      </div>
    </Section>
  )
}

function Color(props: { label: string; color: string; choose: (color: string) => void }) {
  const id = useId()
  return (
    <div className="flex items-center justify-between gap-4 px-4 py-2">
      <label htmlFor={id} className="flex-1 cursor-pointer py-1">
        {props.label}
      </label>
      <span aria-hidden="true" className="text-muted uppercase tabular-nums">
        {props.color}
      </span>
      <input
        id={id}
        type="color"
        value={props.color}
        onChange={(event) => props.choose(event.target.value)}
        className="h-7 w-10 cursor-pointer appearance-none overflow-hidden rounded-sm border border-line-strong bg-page disabled:cursor-default [&::-moz-color-swatch]:border-0 [&::-webkit-color-swatch]:border-0 [&::-webkit-color-swatch-wrapper]:p-0"
      />
    </div>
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
  const input = useRef<HTMLInputElement>(null)
  const [problem, setProblem] = useState<string>()
  const refused = error instanceof ApiError && error.field === 'logo' ? error.message : undefined
  const wrong = problem ?? refused

  const read = async (event: ChangeEvent<HTMLInputElement>) => {
    const { target } = event
    const file = target.files?.[0]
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
    target.value = ''
  }

  return (
    <div className="flex flex-col gap-2">
      <p className="font-medium">Logo</p>
      <div className="flex flex-wrap items-center gap-4 rounded-md border border-line bg-raised p-4">
        <span className="grid h-14 w-36 place-items-center rounded-md border border-line bg-page p-3">
          <img
            src={logo ?? ownLogo}
            alt={logo ? 'Your logo' : 'Podnest’s logo'}
            className="max-h-7 max-w-full object-contain"
          />
        </span>
        {mayEdit && (
          <div className="flex flex-wrap gap-2">
            <input
              ref={input}
              type="file"
              aria-label="Logo"
              tabIndex={-1}
              accept={LOGO_KINDS.join()}
              onChange={read}
              className="hidden"
            />
            <Button
              look="plain"
              aria-describedby={`${id}-note`}
              onClick={() => input.current?.click()}
            >
              <ImageUp size={16} />
              {logo ? 'Change logo' : 'Choose a logo'}
            </Button>
            {logo && (
              <Button
                look="danger-soft"
                onClick={() => {
                  setProblem(undefined)
                  choose(null)
                }}
              >
                Remove logo
              </Button>
            )}
          </div>
        )}
      </div>
      <p
        id={`${id}-note`}
        role={wrong ? 'alert' : undefined}
        className={wrong ? 'text-failed' : 'text-muted'}
      >
        {wrong ?? 'A PNG, JPEG or WebP picture up to 256 KB. It is shown on black.'}
      </p>
    </div>
  )
}

/** Only a picture: nothing in it can be used, and a screen reader skips it. */
function Preview({ look }: { look: Look }) {
  const { button, button_text, focus } = look.colors
  const colors = { background: button, color: button_text } satisfies CSSProperties
  const name = look.name.trim()
  return (
    <div
      aria-hidden="true"
      className="flex flex-col justify-center gap-4 border-line bg-dots p-6 max-lg:border-t max-md:p-5 lg:border-l"
    >
      <div className="mx-auto w-full max-w-lg overflow-hidden rounded-lg border border-line-strong bg-page shadow-over">
        <div className="flex h-9 items-center gap-1.5 border-b border-line bg-raised px-3 text-[13px]">
          <span className="size-2.5 rounded-full bg-line-strong" />
          <span className="size-2.5 rounded-full bg-line-strong" />
          <span className="size-2.5 rounded-full bg-line-strong" />
          <span className="ml-3 truncate rounded-sm bg-page px-3 py-0.5 text-muted">
            Sign in · {name || 'Podnest'}
          </span>
        </div>
        <div className="mx-auto flex w-64 max-w-full flex-col gap-4 px-2 py-10">
          <div className="flex h-7 items-center">
            {look.logo ? (
              <img src={look.logo} alt="" className="max-h-7 max-w-full object-contain" />
            ) : name ? (
              <span className="truncate text-lg font-medium">{name}</span>
            ) : (
              <img src={ownLogo} alt="" className="h-7" />
            )}
          </div>
          <p className="text-lg font-semibold">Sign in</p>
          <div className="flex flex-col gap-2">
            <span className="font-medium">Email</span>
            <span
              className="flex h-10 items-center rounded-md border border-line-strong px-3"
              style={{ outline: `2px solid ${focus}`, outlineOffset: 2 }}
            >
              ada@example.com
            </span>
          </div>
          <span
            className="flex h-10 items-center justify-center rounded-md font-medium"
            style={colors}
          >
            Sign in
          </span>
        </div>
      </div>
      <p className="text-center text-muted">This is how it will look.</p>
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
