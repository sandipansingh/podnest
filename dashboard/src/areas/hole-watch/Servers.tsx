import { useState } from 'react'
import { api } from '../../api/client'
import type { WatchedServer } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { Time } from './HoleWatch'
import { describeWatch, HOURS, watchOf } from './words'

type Open = { what: 'set' | 'off'; server: WatchedServer }

/** Which servers are checked. Only for the owner of the install. */
export function Servers({ servers }: { servers: WatchedServer[] }) {
  const [open, setOpen] = useState<Open>()
  const refresh = useRefresh()
  const check = api.useMutation('post', '/servers/{id}/hole-watch/check', { onSuccess: refresh })
  const close = () => setOpen(undefined)
  return (
    <Section
      title="Nightly check"
      about="Podnest compares the programs in running apps with a list of known holes. Nothing about your apps leaves the server."
    >
      <Problem error={check.error} />
      <List label="Nightly check">
        {servers.map((server) => (
          <Row
            key={server.id}
            title={
              <span className="flex flex-wrap items-center gap-3">
                {server.name}
                <State server={server} />
              </span>
            }
            about={<About server={server} />}
          >
            {server.watch ? (
              <>
                <Button
                  look="plain"
                  aria-label={`Check ${server.name} now`}
                  disabled={server.working || check.isPending}
                  onClick={() => check.mutate({ params: { path: { id: server.id } } })}
                >
                  Check now
                </Button>
                <Button
                  look="plain"
                  aria-label={`Change the check of ${server.name}`}
                  onClick={() => setOpen({ what: 'set', server })}
                >
                  Change
                </Button>
                <Button
                  look="warn-soft"
                  aria-label={`Switch the check of ${server.name} off`}
                  onClick={() => setOpen({ what: 'off', server })}
                >
                  Switch off
                </Button>
              </>
            ) : (
              <Button
                look="go-soft"
                aria-label={`Switch the check of ${server.name} on`}
                onClick={() => setOpen({ what: 'set', server })}
              >
                Switch on
              </Button>
            )}
          </Row>
        ))}
      </List>
      {open?.what === 'set' && <Settings server={open.server} close={close} />}
      {open?.what === 'off' && <SwitchOff server={open.server} close={close} />}
    </Section>
  )
}

function State({ server }: { server: WatchedServer }) {
  if (!server.watch) return <Status look="asleep">Off</Status>
  if (server.working) return <Status look="building">Checking</Status>
  if (server.problem) return <Status look="failed">Did not finish</Status>
  return <Status look="live">On</Status>
}

function About({ server }: { server: WatchedServer }) {
  if (!server.watch) return 'Its apps are not checked.'
  return (
    <>
      {describeWatch(server.watch)}
      {server.checked_at && (
        <>
          {' '}
          Last check: <Time at={server.checked_at} />.
        </>
      )}
      {server.problem && !server.working && (
        <span className="block text-failed">{server.problem}</span>
      )}
    </>
  )
}

type WindowProps = { server: WatchedServer; close: () => void }

function Settings({ server, close }: WindowProps) {
  const refresh = useRefresh()
  const save = api.useMutation('put', '/servers/{id}/hole-watch', {
    onSuccess: async (answer) => {
      close()
      offerUndo(
        server.watch
          ? `The nightly check of ${server.name} was changed.`
          : `${server.name} is checked now, and then every night.`,
        answer,
      )
      await refresh()
    },
  })
  const { error } = save
  const here = new Intl.DateTimeFormat().resolvedOptions().timeZone
  return (
    <FormWindow
      title={server.watch ? 'Change the nightly check' : `Check ${server.name} every night?`}
      action={server.watch ? 'Save' : 'Switch it on'}
      pending={save.isPending}
      error={error}
      fields={['hour', 'time_zone']}
      close={close}
      send={(form) => save.mutate({ params: { path: { id: server.id } }, body: watchOf(form) })}
    >
      <p className="text-muted">
        It looks at the apps and databases of all teams on this server. Each check needs 5 GB of
        free disk and 512 MB of memory for a while. Java libraries are not checked.
      </p>
      <Select
        label="Tell teams about"
        name="tell_about"
        defaultValue={server.watch?.tell_about ?? 'high'}
        hint="Only holes that a newer version closes, and each one once. This page shows all."
      >
        <option value="high">Critical and high holes</option>
        <option value="critical">Only critical holes</option>
      </Select>
      <div className="grid grid-cols-2 items-start gap-3">
        <Select label="At" name="hour" defaultValue={server.watch?.hour ?? 3} error={error}>
          {HOURS.map(({ hour, text }) => (
            <option key={hour} value={hour}>
              {text}
            </option>
          ))}
        </Select>
        <Field
          label="Time zone"
          name="time_zone"
          defaultValue={server.watch?.time_zone ?? here}
          required
          error={error}
        />
      </div>
    </FormWindow>
  )
}

function SwitchOff({ server, close }: WindowProps) {
  const refresh = useRefresh()
  const off = api.useMutation('delete', '/servers/{id}/hole-watch', {
    onSuccess: async (answer) => {
      close()
      offerUndo(`${server.name} is not checked any more.`, answer)
      await refresh()
    },
  })
  return (
    <Confirm
      title={`Stop checking ${server.name}?`}
      action="Switch it off"
      look="warn"
      pending={off.isPending}
      error={off.error}
      onConfirm={() => off.mutate({ params: { path: { id: server.id } } })}
      close={close}
    >
      <p>Nobody hears about new holes in its apps then.</p>
    </Confirm>
  )
}
