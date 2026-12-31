import { useMutation } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { encode } from 'uqr'
import { api, client, codeOf } from '../../api/client'
import type { Me, MyTeam, TwoFactor } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Status } from '../../ui/Status'
import { Row } from '../../ui/Table'
import { Confirm } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { closeUndo } from '../../ui/undo'
import { useRefresh } from '../projects/data'
import { FormWindow, OnlyOnce } from '../teams/parts'
import { useAgain } from './again'

export function TwoFactorCodes({ me, show }: { me: Me } & Show) {
  const on = me.two_factor
  return (
    <Row
      title={
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
          Two-factor codes <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>
        </span>
      }
      about="After your password, Podnest also asks for a code from an app on your phone."
    >
      {on ? <On teams={me.teams} show={show} /> : <Off show={show} />}
    </Row>
  )
}

/** On the page and not in a window, because the Escape key can close every window. */
export function RecoveryCodes({ codes, close }: { codes: string[]; close: () => void }) {
  return (
    <OnlyOnce
      title="Your recovery codes"
      label="All recovery codes"
      secret={codes.join(' ')}
      close={close}
    >
      <p>
        Save these codes now, they are shown only this once. Without your phone, each of them lets
        you in one time.
      </p>
      <ul className="grid grid-cols-1 gap-x-6 gap-y-1 font-mono sm:grid-cols-2 lg:grid-cols-5">
        {codes.map((code) => (
          <li key={code}>{code}</li>
        ))}
      </ul>
      <p>
        You are signed out everywhere else. Passkeys and{' '}
        <Link to="/api-keys" target="_blank" className="text-text underline">
          API keys
        </Link>{' '}
        from before go on working, so remove those that you do not know.
      </p>
    </OnlyOnce>
  )
}

type Show = { show: (codes: string[]) => void }

function Off({ show }: Show) {
  const again = useAgain()
  const start = useMutation({
    gcTime: 0,
    mutationFn: async () => (await again(() => client.POST('/me/two-factor'))).data!,
  })
  return (
    <>
      <Problem error={start.error} />
      <Button look="go-soft" disabled={start.isPending} onClick={() => start.mutate()}>
        Switch on
      </Button>
      {start.data && <FirstCode setup={start.data} show={show} close={() => start.reset()} />}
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
    <FormWindow
      title="Switch two-factor codes on"
      action="Switch on"
      pending={confirm.isPending}
      error={confirm.error}
      fields={['code']}
      send={(form) => confirm.mutate(String(form.get('code') ?? '').trim())}
      close={close}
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
      {codeOf(confirm.error) === 'invalid' && (
        <p className="text-muted">If it stays wrong, cancel and start again.</p>
      )}
    </FormWindow>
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

function On({ teams, show }: Show & { teams: MyTeam[] }) {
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
    <>
      <Button look="warn-soft" onClick={() => setAsking('codes')}>
        Make new recovery codes
      </Button>
      <Button look="warn-soft" onClick={() => setAsking('off')}>
        Switch off
      </Button>
      {asking === 'codes' && (
        <Confirm
          look="warn"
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
          look="warn"
          title="Switch two-factor codes off?"
          action="Switch off codes"
          pending={stop.isPending}
          error={stop.error}
          onConfirm={() => stop.mutate()}
          close={close}
        >
          <p>Your password alone is then enough to sign in. Your recovery codes stop working.</p>
          {[...new Map(teams.map((team) => [team.id, team.name]))].map(([id, name]) => (
            <Loses key={id} id={id} name={name} />
          ))}
        </Confirm>
      )}
    </>
  )
}

/** What the person cannot reach without codes. */
function Loses({ id, name }: { id: string; name: string }) {
  const rule = api.useQuery('get', '/teams/{id}/two-factor', { params: { path: { id } } })
  if (!rule.data?.required) return null
  return (
    <p>
      The team {name} requires codes. You and your API keys cannot reach it until you set them up
      again.
    </p>
  )
}
