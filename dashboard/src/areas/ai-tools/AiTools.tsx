import { Link } from '@tanstack/react-router'
import { type ReactNode, useId, useState } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import { Button, buttonLook, Empty, Load, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Check, TextArea } from '../../ui/fields'
import { Steps } from '../../ui/Window'
import { useChangeSettings } from '../settings/data'
import { ByAddress } from './ByAddress'
import { allowedIn, canConnect, choices, forApp } from './tools'

export default function AiTools() {
  return (
    <Screen
      title="AI tools"
      about="Let an AI app look at your projects, deploy and change things. It never gets more rights than you have."
    >
      <div className="grid items-start gap-6 xl:grid-cols-2">
        <div className="flex min-w-0 flex-col gap-6">
          <Connect />
          <ByAddress />
        </div>
        <Allowed />
      </div>
    </Screen>
  )
}

function Connect() {
  const url = window.location.origin
  return (
    <Section
      title="Connect an AI app"
      about="For apps that take MCP servers. Everyone can connect their own, with their own key."
    >
      {!canConnect(url) && (
        <Problem
          error={
            new Error(
              'An AI app needs https to connect, or others could read the key on the way. Open the dashboard at its https address first.',
            )
          }
        />
      )}
      <Box>
        <Steps
          steps={[
            {
              title: 'Get the program',
              children: (
                <p className="text-muted">
                  Put <code className="font-mono">podnest</code> on the computer where the AI app
                  runs.
                </p>
              ),
            },
            {
              title: 'Make a key for it',
              children: (
                <>
                  <p className="text-muted">
                    Tick “An AI uses this key”. Other keys are refused. Choose only what the AI
                    needs.
                  </p>
                  <Link to="/api-keys" className={`self-start ${buttonLook('plain')}`}>
                    Make a key
                  </Link>
                </>
              ),
            },
            {
              title: 'Tell the AI app about Podnest',
              children: (
                <TextArea
                  label="Settings for the AI app"
                  hint="Copy this into the app’s settings for MCP servers, and put your key in it. If the app asks for each part, use the same command, arguments and environment variable."
                  readOnly
                  rows={15}
                  value={forApp(url)}
                  onFocus={(event) => event.currentTarget.select()}
                />
              ),
            },
            {
              title: 'Try it',
              children: (
                <p className="text-muted">
                  Start the AI app again and ask it something, such as “Which projects are on
                  Podnest?”
                </p>
              ),
            },
          ]}
        />
      </Box>
    </Section>
  )
}

function Box({ children }: { children: ReactNode }) {
  return <div className="rounded-lg border border-line bg-panel p-6 shadow-card">{children}</div>
}

function Allowed() {
  const settings = api.useQuery('get', '/settings')
  return (
    <Section
      title="What an AI may do without asking"
      about={
        <>
          It looks at things and makes safe changes by itself, such as a deploy. Risky changes wait
          in{' '}
          <Link to="/approvals" className="underline">
            Approvals
          </Link>{' '}
          until a person says yes.
        </>
      }
    >
      {codeOf(settings.error) === 'forbidden' ? (
        <Empty>
          Only people in the first team of this install can see and change the exceptions.
        </Empty>
      ) : (
        <Load query={settings}>
          {({ values }) => {
            const saved = allowedIn(values['mcp.allowed_actions'])
            // New values from the server, for example after an undo, start the form again.
            return <AllowedForm key={saved.join()} saved={saved} />
          }}
        </Load>
      )}
    </Section>
  )
}

function AllowedForm({ saved }: { saved: string[] }) {
  const id = useId()
  const [allowed, setAllowed] = useState(saved)
  const [asking, setAsking] = useState(false)
  const mayEdit = useCan()('settings.update')
  const save = useChangeSettings('What an AI may do without asking was changed.')
  const boxes = choices(saved)
  const added = boxes.filter(({ action }) => allowed.includes(action) && !saved.includes(action))
  const same = added.length === 0 && allowed.length === saved.length
  const send = () => save.change({ 'mcp.allowed_actions': allowed })
  return (
    <form
      className="rounded-lg border border-line bg-panel p-6 shadow-card"
      onSubmit={(event) => {
        event.preventDefault()
        if (added.length > 0) setAsking(true)
        else send()
      }}
    >
      <fieldset disabled={!mayEdit} aria-labelledby={id} className="flex flex-col gap-3">
        <legend id={id} className="mb-3">
          Every AI on this install may do these without asking, if its key has the right:
        </legend>
        {boxes.map(({ action, label, hint }) => (
          <Check
            key={action}
            label={label}
            hint={hint}
            checked={allowed.includes(action)}
            onChange={({ target }) =>
              setAllowed((now) =>
                target.checked ? [...now, action] : now.filter((one) => one !== action),
              )
            }
          />
        ))}
        <p className="text-muted">
          What is deleted stays in the bin for 7 days. After that it is gone, also the data of a
          database.
        </p>
        {!asking && <Problem error={save.error} />}
        {mayEdit && (
          <Button type="submit" className="self-start" disabled={same || save.isPending}>
            Save
          </Button>
        )}
      </fieldset>
      {asking && (
        <Confirm
          look="warn"
          title="Let every AI do this without asking?"
          action="Allow"
          pending={save.isPending}
          error={save.error}
          onConfirm={send}
          close={() => setAsking(false)}
        >
          <ul className="list-disc pl-5">
            {added.map(({ action, label }) => (
              <li key={action}>{label}</li>
            ))}
          </ul>
          <p>
            Text in a log or a repository can trick an AI. You have 7 days to take something out of
            the bin.
          </p>
        </Confirm>
      )}
    </form>
  )
}
