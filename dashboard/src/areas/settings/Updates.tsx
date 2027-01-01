import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Version } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { useNow } from '../../ui/now'
import { StateLine } from '../../ui/State'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { ago } from '../deploys/words'
import { useChangeSettings } from './data'
import { Page } from './Page'
import { type Asked, progressOf } from './update'

const LATE = 2 * 60_000

/** Which version runs, whether the part that deploys apps is well, and updates. */
export default function Updates() {
  const [asked, setAsked] = useState<Asked>()
  const [open, setOpen] = useState(false)
  const can = useCan()
  const settings = api.useQuery('get', '/settings')
  useEffect(() => {
    if (!asked || asked.late) return
    const timer = setTimeout(() => setAsked({ ...asked, late: true }), LATE)
    return () => clearTimeout(timer)
  }, [asked])
  const query = api.useQuery(
    'get',
    '/system/version',
    {},
    {
      // Podnest is away for a moment in the middle of it, so this keeps asking after an error too.
      refetchInterval: ({ state }) =>
        progressOf(state.data?.update, asked) === 'going' ? 3_000 : false,
    },
  )
  const now = query.data
  const progress = progressOf(now?.update, asked)
  return (
    <Page
      actions={
        now &&
        can('system.update') && (
          <Button disabled={progress === 'going'} onClick={() => setOpen(true)}>
            Update Podnest
          </Button>
        )
      }
    >
      <Load query={query}>{(found) => <Now now={found} progress={progress} />}</Load>
      {settings.data && <Look on={settings.data.values['updates.look'] === true} />}
      {settings.data && <Automatic on={settings.data.values['updates.automatic'] === true} />}
      <Section title="If a new version makes trouble">
        <List label="Ways back">
          <Row
            title="It does not start"
            about="Podnest goes back to the version before by itself."
          />
          <Row
            title="It starts, but something is wrong"
            about={
              <>
                Run <span className="font-mono text-text">podnest-admin back</span> on the server to
                get the version before.
              </>
            }
          />
        </List>
      </Section>
      {open && now && (
        <Ask
          close={() => setOpen(false)}
          started={() => {
            setAsked({ last: now.update?.at ?? 0 })
            setOpen(false)
          }}
        />
      )}
    </Page>
  )
}

const WORDS = {
  going: ['building', 'Updating'],
  done: ['live', 'Done'],
  failed: ['failed', 'Failed'],
  late: ['failed', 'Not started'],
} as const

type NowProps = { now: Version; progress: ReturnType<typeof progressOf> }

function Now({ now, progress }: NowProps) {
  // This page was loaded with the version from before an update.
  const [loaded] = useState(now.version)
  const time = useNow()
  const { update, engine, version, newest } = now
  return (
    <div className="flex flex-col gap-4">
      {progress !== 'going' && engine.status !== 'ok' && (
        <Problem error={new Error(engine.message ?? 'Deploys do not work right now.')} />
      )}
      {progress === 'failed' && update && (
        <Problem error={new Error(`The last update failed. ${update.message ?? ''}`.trim())} />
      )}
      {progress === 'late' && (
        <Problem
          error={
            new Error(
              'The server did not start the update. Run "podnest-admin update" on the server.',
            )
          }
        />
      )}
      <output className="empty:hidden">
        {progress === 'going' && (
          <span className="block rounded-lg border border-line bg-panel px-5 py-4 shadow-card">
            <StateLine look="building" word="Updating.">
              {update?.message || 'The dashboard may be away for about a minute.'}
            </StateLine>
          </span>
        )}
      </output>
      {loaded !== version && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-line bg-panel px-5 py-4 shadow-card">
          <p>Podnest {version} runs now. This page still shows the dashboard from before.</p>
          <Button look="plain" onClick={() => window.location.reload()}>
            Load the new dashboard
          </Button>
        </div>
      )}
      <Facts
        facts={[
          {
            title: 'Version',
            value: newest ? `Podnest ${version}. ${newest} is out` : `Podnest ${version}`,
          },
          {
            title: 'Deploys',
            value:
              engine.status === 'ok' ? (
                <StateLine look="live" word="Working" />
              ) : progress === 'going' ? (
                <StateLine look="building" word="Updating" />
              ) : (
                <StateLine look="failed" word="Not working" />
              ),
          },
          {
            title: 'Last update',
            value:
              progress === 'none' ? (
                'None yet'
              ) : (
                <StateLine look={WORDS[progress][0]} word={WORDS[progress][1]}>
                  {update?.at && progress !== 'going' && progress !== 'late' && (
                    <span title={new Date(update.at).toLocaleString()}>{ago(update.at, time)}</span>
                  )}
                </StateLine>
              ),
          },
          {
            title: 'What it did',
            value: (
              <span title={update?.message}>
                {(progress !== 'late' && update?.message) || 'Nothing yet'}
              </span>
            ),
          },
        ]}
      />
    </div>
  )
}

function Ask({ close, started }: { close: () => void; started: () => void }) {
  const start = api.useMutation('post', '/system/update', { onSuccess: started })
  return (
    <Confirm
      title="Update Podnest to the newest version?"
      action="Update Podnest"
      pending={start.isPending}
      error={start.error}
      onConfirm={() => start.mutate({})}
      close={close}
    >
      <p>The dashboard is away for about a minute. Your sites keep running.</p>
    </Confirm>
  )
}

function Look({ on }: { on: boolean }) {
  const can = useCan()
  const save = useChangeSettings(
    on ? 'Podnest no longer looks for new versions.' : 'Podnest looks for new versions now.',
  )
  return (
    <Section title="New versions">
      <List label="New versions">
        <Row
          title={
            <span className="flex flex-wrap items-center gap-2">
              Say when a new version is out
              <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>
            </span>
          }
          about="Once a day, Podnest asks where its versions are kept which one is the newest. It sends nothing about your server. You see it here, and your places for notifications hear about it once."
        >
          {can('settings.update') && (
            <Button
              look={on ? 'warn-soft' : 'go-soft'}
              aria-label={`Switch looking for new versions ${on ? 'off' : 'on'}`}
              disabled={save.isPending}
              onClick={() => save.change({ 'updates.look': !on })}
            >
              {on ? 'Switch off' : 'Switch on'}
            </Button>
          )}
        </Row>
      </List>
      <Problem error={save.error} />
    </Section>
  )
}

function Automatic({ on }: { on: boolean }) {
  const can = useCan()
  const save = useChangeSettings(
    on ? 'Automatic updates were switched off.' : 'Automatic updates were switched on.',
  )
  return (
    <Section title="Automatic updates">
      <List label="Automatic updates">
        <Row
          title={
            <span className="flex flex-wrap items-center gap-2">
              Update once a day
              <Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>
            </span>
          }
          about="Podnest looks for a new version and installs it. One that did not start, or that you went back from, is left out, and the next one is tried."
        >
          {can('settings.update') && (
            <Button
              look={on ? 'warn-soft' : 'go-soft'}
              aria-label={`Switch automatic updates ${on ? 'off' : 'on'}`}
              disabled={save.isPending}
              onClick={() => save.change({ 'updates.automatic': !on })}
            >
              {on ? 'Switch off' : 'Switch on'}
            </Button>
          )}
        </Row>
      </List>
      <Problem error={save.error} />
    </Section>
  )
}
