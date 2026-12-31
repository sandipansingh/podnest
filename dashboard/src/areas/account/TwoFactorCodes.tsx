import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { encode } from 'uqr'
import { client, codeOf } from '../../api/client'
import type { TwoFactor } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { closeUndo } from '../../ui/undo'
import { useRefresh } from '../projects/data'
import { OnlyOnce, Section } from '../teams/parts'
import { useAgain } from './again'

export function TwoFactorCodes({ on }: { on: boolean }) {
  const [codes, setCodes] = useState<string[]>()
  return (
    <>
      <Section title="Two-factor codes">
        <p className="text-muted">
          After your password, Podnest also asks for a code from an app on your phone.
        </p>
        <p>
          They are <strong className="font-medium">{on ? 'on' : 'off'}</strong>.
        </p>
        {on ? <On show={setCodes} /> : <Off show={setCodes} />}
      </Section>
      {codes && (
        <OnlyOnce
          title="Your recovery codes"
          label="All recovery codes"
          secret={codes.join(' ')}
          close={() => setCodes(undefined)}
        >
          <p>
            Save these codes now, they are shown only this once. Without your phone, each of them
            lets you in one time.
          </p>
          <ul className="grid grid-cols-1 gap-1 font-mono sm:grid-cols-2">
            {codes.map((code) => (
              <li key={code}>{code}</li>
            ))}
          </ul>
        </OnlyOnce>
      )}
    </>
  )
}

type Show = { show: (codes: string[]) => void }

function Off({ show }: Show) {
  const again = useAgain()
  const start = useMutation({
    gcTime: 0,
    mutationFn: async () => (await again(() => client.POST('/me/two-factor'))).data!,
  })
  if (start.data) return <FirstCode setup={start.data} show={show} close={() => start.reset()} />
  return (
    <>
      <Problem error={start.error} />
      <Button
        look="plain"
        className="self-start"
        disabled={start.isPending}
        onClick={() => start.mutate()}
      >
        Switch on
      </Button>
    </>
  )
}

function FirstCode({ setup, show, close }: Show & { setup: TwoFactor; close: () => void }) {
  const again = useAgain()
  const refresh = useRefresh()
  const confirm = useMutation({
    gcTime: 0,
    mutationFn: async (code: string) => {
      const body = { id: setup.id, code }
      return (await again(() => client.POST('/me/two-factor/confirm', { body }))).data!
    },
    onSuccess: async (answer) => {
      closeUndo()
      if ('recovery_codes' in answer) show(answer.recovery_codes)
      await refresh()
    },
  })
  return (
    <form
      className="flex max-w-md flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        confirm.mutate(String(new FormData(event.currentTarget).get('code') ?? '').trim())
      }}
    >
      <p>Scan this with your authenticator app, then enter the code that it shows.</p>
      <Picture text={setup.url} />
      <p>
        If you cannot scan it, type this key into the app:{' '}
        <code className="font-mono break-all">{setup.secret}</code>
      </p>
      <Field
        ref={focus}
        label="Code"
        name="code"
        inputMode="numeric"
        autoComplete="one-time-code"
        required
        error={confirm.error}
      />
      <Problem error={confirm.error} fields={['code']} />
      <div className="flex flex-wrap gap-2">
        <Button type="submit" disabled={confirm.isPending}>
          Switch on
        </Button>
        <Button look="plain" onClick={close}>
          {codeOf(confirm.error) === 'invalid' ? 'Start again' : 'Cancel'}
        </Button>
      </div>
    </form>
  )
}

/** A QR code, made in the browser so that the key goes nowhere else. Apps want dark on white. */
function Picture({ text }: { text: string }) {
  const { size, data } = encode(text, { border: 4 })
  const dark = data.flatMap((row, y) => row.flatMap((on, x) => (on ? `M${x} ${y}h1v1h-1z` : [])))
  return (
    <svg
      role="img"
      aria-label="QR code for your authenticator app"
      viewBox={`0 0 ${size} ${size}`}
      shapeRendering="crispEdges"
      className="w-56 max-w-full self-start rounded-sm"
    >
      <rect width={size} height={size} fill="#fff" />
      <path d={dark.join('')} fill="#000" />
    </svg>
  )
}

function On({ show }: Show) {
  const [asking, setAsking] = useState<'codes' | 'off'>()
  const again = useAgain()
  const refresh = useRefresh()
  const renew = useMutation({
    gcTime: 0,
    mutationFn: async () => (await again(() => client.POST('/me/two-factor/recovery-codes'))).data!,
    onSuccess: async (answer) => {
      closeUndo()
      if ('recovery_codes' in answer) show(answer.recovery_codes)
      setAsking(undefined)
      // Forgets the codes here too.
      renew.reset()
      await refresh()
    },
  })
  const stop = useMutation({
    mutationFn: () => again(() => client.DELETE('/me/two-factor')),
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  const close = () => {
    renew.reset()
    stop.reset()
    setAsking(undefined)
  }
  return (
    <div className="flex flex-wrap gap-2">
      <Button look="plain" onClick={() => setAsking('codes')}>
        Make new recovery codes
      </Button>
      <Button look="plain" onClick={() => setAsking('off')}>
        Switch off
      </Button>
      {asking === 'codes' && (
        <Confirm
          title="Make new recovery codes?"
          action="Make new codes"
          pending={renew.isPending}
          error={renew.error}
          onConfirm={() => renew.mutate()}
          close={close}
        >
          <p>Your old recovery codes stop working.</p>
        </Confirm>
      )}
      {asking === 'off' && (
        <Confirm
          title="Switch two-factor codes off?"
          action="Switch off codes"
          pending={stop.isPending}
          error={stop.error}
          onConfirm={() => stop.mutate()}
          close={close}
        >
          <p>Your password alone is then enough to sign in. Your recovery codes stop working.</p>
        </Confirm>
      )}
    </div>
  )
}
