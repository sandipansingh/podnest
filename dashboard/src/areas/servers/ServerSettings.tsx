import { useNavigate } from '@tanstack/react-router'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { ServerDetails } from '../../api/schema'
import { Button, Field, Panel, Problem } from '../../ui'
import { Copy } from '../../ui/Copy'
import { Section } from '../../ui/Card'
import { Check } from '../../ui/fields'
import { Confirm, offerUndo } from '../../ui/changes'
import { Front } from '../fronts/Front'
import { formOf } from '../projects/settings'
import { ChangeKey } from './ChangeKey'
import { useCheck, useRefreshServers, useServers } from './data'

import { editOf, waysTo } from './server'
import { mayChange, mayRemove } from './tabs'
import { Through } from './Through'

export default function ServerSettings({ server }: { server: ServerDetails }) {
  const can = useCan()
  const change = mayChange(can, server)
  const { name, host, port, username, roles, builds_at_once: builds, via_id } = server
  const { build_memory_mb: memory, build_minutes: minutes } = server
  const saved = [name, host, port, username, roles, builds, memory, minutes, via_id]
  return (
    <div className="flex max-w-4xl flex-col gap-8">
      {change && <Edit key={JSON.stringify(saved)} server={server} />}
      {change && <Front server={server} />}
      {change && server.fingerprint && <ChangeKey server={server} />}
      {change && server.fingerprint && <NewKey server={server} />}
      {mayRemove(can, server) && (
        <Section title="Remove">
          <div className="divide-y divide-line rounded-lg border border-line bg-panel">
            {server.rented?.order === 'placed' && <GiveBack server={server} />}
            <Forget server={server} />
          </div>
        </Section>
      )}
    </div>
  )
}

function Edit({ server }: { server: ServerDetails }) {
  const remote = Boolean(server.host)
  const refresh = useRefreshServers()
  const servers = useServers()
  const save = api.useMutation('patch', '/servers/{id}', {
    onSuccess: async (answer) => {
      offerUndo('The server was changed.', answer)
      await refresh()
    },
  })
  const { error } = save
  const builds = ['builds_at_once', 'build_memory_mb', 'build_minutes']
  const fields = ['name', ...builds, ...(remote ? ['host', 'username', 'port', 'via_id'] : [])]
  return (
    <Section title="General">
      <Panel>
        <form
          className="flex max-w-120 flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            const body = editOf(server, formOf(event.currentTarget))
            if (body) save.mutate({ params: { path: { id: server.id } }, body })
          }}
        >
          <Field label="Name" name="name" required defaultValue={server.name} error={error} />
          {remote && (
            <>
              <Field
                label="Address"
                name="host"
                required
                autoCapitalize="none"
                defaultValue={server.host ?? ''}
                hint="After a new address, port, user or way, check the server again."
                error={error}
              />
              <div className="grid gap-5 sm:grid-cols-2">
                <Field
                  label="User"
                  name="username"
                  required
                  autoCapitalize="none"
                  defaultValue={server.username ?? ''}
                  error={error}
                />
                <Field
                  label="SSH port"
                  name="port"
                  type="number"
                  required
                  min={1}
                  max={65535}
                  defaultValue={server.port ?? 22}
                  error={error}
                />
              </div>
              {servers.data && (
                <Through
                  ways={waysTo(servers.data, server.team_id ?? null, server.id)}
                  chosen={server.via_id}
                  error={error}
                />
              )}
            </>
          )}
          <fieldset className="flex flex-col gap-2">
            <legend className="mb-2 font-medium">What it does</legend>
            <input type="hidden" name="has_roles" value="1" />
            <Check
              label="Runs apps, databases and other services"
              name="role_run"
              defaultChecked={server.roles.includes('run')}
              hint="Without it, nothing new comes here. What runs here already stays."
            />
            <Check
              label="Builds apps"
              name="role_build"
              defaultChecked={server.roles.includes('build')}
              hint={
                remote
                  ? 'Apps that choose “On a build server” can then be built here.'
                  : 'Without it, a build server builds every app, so you need one.'
              }
            />
          </fieldset>
          <Field
            label="Builds side by side"
            name="builds_at_once"
            type="number"
            required
            min={1}
            defaultValue={server.builds_at_once}
            hint="More builds at once need more memory. The others wait."
            error={error}
          />
          <div className="grid gap-5 sm:grid-cols-2">
            <Field
              label="Memory for a build (MB)"
              name="build_memory_mb"
              type="number"
              min={256}
              defaultValue={server.build_memory_mb ?? ''}
              hint="Empty means half of the server’s memory, up to 8192. Running apps need the rest."
              error={error}
            />
            <Field
              label="Longest build (minutes)"
              name="build_minutes"
              type="number"
              min={1}
              max={1440}
              defaultValue={server.build_minutes ?? ''}
              hint="Empty means 60. Then the build is stopped, so that the next one can start."
              error={error}
            />
          </div>
          <Problem error={error} fields={fields} />
          <Button type="submit" look="plain" disabled={save.isPending} className="self-start">
            Save
          </Button>
        </form>
      </Panel>
    </Section>
  )
}

function NewKey({ server }: { server: ServerDetails }) {
  const check = useCheck(server.id)
  const [fingerprint, setFingerprint] = useState<string>()
  const trust = api.useMutation('post', '/servers/{id}/trust-new-key', {
    onSuccess: () => {
      setFingerprint(undefined)
      check.run()
    },
    onError: () => setFingerprint(undefined),
  })
  return (
    <Section
      title="After you installed it again"
      about="It then has a new key, and Podnest does not sign in until you confirm it."
    >
      <Panel>
        <form
          className="flex flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            setFingerprint(formOf(event.currentTarget).fingerprint)
          }}
        >
          <div className="flex flex-col gap-2">
            <p>
              Run this on the server itself, for example in the console of your host, and copy the
              part that starts with SHA256.
            </p>
            <Copy text="ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub" label="the command" />
          </div>
          <Field
            label="Fingerprint of the new key"
            name="fingerprint"
            required
            autoCapitalize="none"
            autoComplete="off"
            placeholder="SHA256:…"
            error={trust.error}
          />
          <Problem error={trust.error ?? check.error} fields={['fingerprint']} />
          <Button type="submit" look="warn-soft" disabled={trust.isPending} className="self-start">
            Trust new key
          </Button>
        </form>
      </Panel>
      {fingerprint && (
        <Confirm
          look="warn"
          title={`Trust the new key of ${server.name}?`}
          action="Trust new key"
          pending={trust.isPending}
          onConfirm={() =>
            trust.mutate({ params: { path: { id: server.id } }, body: { fingerprint } })
          }
          close={() => setFingerprint(undefined)}
        >
          <p>
            Only do this if you installed the server again. Otherwise another machine may be
            pretending to be it. You cannot undo this.
          </p>
          <p className="font-mono break-all">{fingerprint}</p>
        </Confirm>
      )}
    </Section>
  )
}

type StepProps = { title: string; about: string; button: string; open: () => void }

const Step = ({ title, about, button, open, children }: StepProps & { children?: ReactNode }) => (
  <div className="flex flex-wrap items-center justify-between gap-x-8 gap-y-3 p-5">
    <div className="min-w-0 flex-1 basis-72">
      <h3 className="font-medium">{title}</h3>
      <p className="text-muted">{about}</p>
    </div>
    <Button look="danger" onClick={open}>
      {button}
    </Button>
    {children}
  </div>
)

function GiveBack({ server }: { server: ServerDetails }) {
  const [open, setOpen] = useState(false)
  const refresh = useRefreshServers()
  const give = api.useMutation('post', '/servers/{id}/remove-from-cloud', {
    onSuccess: async () => {
      await refresh()
      setOpen(false)
    },
  })
  return (
    <Step
      title="Give this server back"
      about="The cloud host deletes it. It stays in the list until the host confirms that, so look here again. Some hosts, such as Hostinger, only stop the renewal, and the server runs until the paid time is over."
      button="Give back"
      open={() => setOpen(true)}
    >
      {open && (
        <Confirm
          look="danger"
          title={`Give the server ${server.name} back?`}
          action="Delete everything on it"
          pending={give.isPending}
          error={give.error}
          onConfirm={() => give.mutate({ params: { path: { id: server.id } } })}
          close={() => {
            give.reset()
            setOpen(false)
          }}
        >
          <p>The server and everything on its disk are deleted forever. You cannot undo this.</p>
        </Confirm>
      )}
    </Step>
  )
}

function Forget({ server }: { server: ServerDetails }) {
  const [open, setOpen] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefreshServers()
  const remove = api.useMutation('delete', '/servers/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${server.name} was removed.`, answer)
      // First away from here, because this page is gone when it is read again.
      await navigate({ to: '/servers' })
      await refresh()
    },
  })
  const text = server.rented
    ? 'Podnest only forgets it. It keeps running at the cloud host, and you keep paying for it.'
    : 'Podnest forgets it. Nothing on it is touched, and a host keeps charging for it.'
  return (
    <Step title="Remove this server" about={text} button="Remove server" open={() => setOpen(true)}>
      {open && (
        <Confirm
          look="danger"
          title={`Remove the server ${server.name}?`}
          action="Remove server"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: server.id } } })}
          close={() => {
            remove.reset()
            setOpen(false)
          }}
        >
          <p>{text}</p>
          {server.status === 'offline' && (
            <p className="mt-2">
              Podnest cannot reach it now. If something moved away from it lately, what is left of
              that stays on the server.
            </p>
          )}
        </Confirm>
      )}
    </Step>
  )
}
