import { useNavigate, useParams } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { ServerDetails } from '../../api/schema'
import { Button, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { OnServer } from '../inspect/OnServer'
import { formOf } from '../projects/settings'
import { Trail } from '../projects/tabs'
import { useRefreshServers, useServer } from './data'
import { Copy, State } from './parts'
import { orderWord, priceOf } from './order'
import { addressOf, commandFor, editOf } from './server'
import { Usage } from './ServerUsage'

export default function ServerPage() {
  const { serverId = '' } = useParams({ strict: false })
  const server = useServer(serverId)
  return (
    <div>
      <Trail steps={[{ to: '/servers', title: 'Servers' }]} />
      <Load query={server}>{(data) => <Page key={data.id} server={data} />}</Load>
    </div>
  )
}

function Page({ server }: { server: ServerDetails }) {
  const can = useCan()
  const place = server.team_id ? { team_id: server.team_id } : undefined
  const remote = server.kind !== 'local'
  // People who may use a shared server, but not manage it, do not get its address.
  const known = !remote || Boolean(server.host) || Boolean(server.rented)
  const mayEdit = known && can('servers.update', place)
  const check = useCheck(server.id)
  const { name, host, port, username } = server
  return (
    <Screen
      title={name}
      actions={
        remote &&
        mayEdit && (
          <Button disabled={check.isPending || server.checking} onClick={() => check.run()}>
            Check server
          </Button>
        )
      }
    >
      <Panel>
        <div className="flex flex-col items-start gap-3">
          <output>
            <State status={server.status} checking={server.checking} />
          </output>
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-6 gap-y-1">
            <dt className="text-muted">Address</dt>
            <dd className="break-all">{whereIs(server)}</dd>
            <dt className="text-muted">Used by</dt>
            <dd>{server.team_id ? 'One team' : 'Every team'}</dd>
            {server.rented && (
              <>
                <dt className="text-muted">Price</dt>
                <dd>{priceOf(server.rented.monthly_price)}</dd>
                <dt className="text-muted">Order</dt>
                <dd>{orderWord(server.rented.order)}</dd>
              </>
            )}
            {server.last_seen_at && (
              <>
                <dt className="text-muted">Last answer</dt>
                <dd>{new Date(server.last_seen_at).toLocaleString()}</dd>
              </>
            )}
            {server.fingerprint && (
              <>
                <dt className="text-muted">Its key</dt>
                <dd className="font-mono break-all">{server.fingerprint}</dd>
              </>
            )}
          </dl>
          {server.checking && (
            <p className="text-muted">
              Podnest connects to it and installs Docker if it is missing. That can take some
              minutes.
            </p>
          )}
          {server.problem && <Problem error={new Error(server.problem)} />}
          <Problem error={check.error} />
        </div>
      </Panel>
      {mayEdit && !server.rented && server.public_key && server.status === 'waiting' && (
        <AddKey publicKey={server.public_key} username={username ?? 'root'} />
      )}
      {mayEdit && (
        <Edit
          key={JSON.stringify([name, host, port, username])}
          server={server}
          remote={Boolean(host)}
        />
      )}
      {mayEdit && server.fingerprint && <NewKey server={server} check={check.run} />}
      {can('usage.read', place) && <Usage id={server.id} />}
      <OnServer serverId={server.id} />
      <Panel>
        <h2 className="font-medium">Terminal</h2>
        <p className="text-muted">Planned. This part of Podnest is not built yet.</p>
      </Panel>
      {can('servers.delete', place) && server.rented?.order === 'placed' && (
        <GiveBack server={server} />
      )}
      {remote && known && can('servers.delete', place) && <Forget server={server} />}
    </Screen>
  )
}

function whereIs(server: ServerDetails): string {
  if (server.kind === 'local') return 'Podnest runs here'
  return addressOf(server) ?? (server.rented ? 'None yet' : 'Only its owners see it')
}

function useCheck(id: string) {
  const refresh = useRefreshServers()
  const { mutate, isPending, error } = api.useMutation('post', '/servers/{id}/check', {
    onSuccess: refresh,
  })
  return { run: () => mutate({ params: { path: { id } } }), isPending, error }
}

function AddKey({ publicKey, username }: { publicKey: string; username: string }) {
  return (
    <section aria-labelledby="add-key" className="flex flex-col gap-3">
      <h2 id="add-key" className="font-medium">
        Let Podnest sign in
      </h2>
      <p className="text-muted">
        Run this command on the server as the user {username}. Then press “Check server”. You can
        skip it if the server already accepts the key.
      </p>
      <Copy text={commandFor(publicKey)} label="the command" />
    </section>
  )
}

function Edit({ server, remote }: { server: ServerDetails; remote: boolean }) {
  const refresh = useRefreshServers()
  const save = api.useMutation('patch', '/servers/{id}', {
    onSuccess: async (answer) => {
      offerUndo('The server was changed.', answer)
      await refresh()
    },
  })
  const { error } = save
  return (
    <form
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const body = editOf(server, formOf(event.currentTarget))
        if (body) save.mutate({ params: { path: { id: server.id } }, body })
      }}
    >
      <h2 className="font-medium">Settings</h2>
      <Field label="Name" name="name" required defaultValue={server.name} error={error} />
      {remote && (
        <>
          <Field
            label="Address"
            name="host"
            required
            autoCapitalize="none"
            defaultValue={server.host ?? ''}
            hint="After a new address, port or user, check the server again."
            error={error}
          />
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
        </>
      )}
      <Problem error={error} fields={remote ? ['name', 'host', 'username', 'port'] : ['name']} />
      <Button type="submit" disabled={save.isPending} className="self-start">
        Save
      </Button>
    </form>
  )
}

function NewKey({ server, check }: { server: ServerDetails; check: () => void }) {
  const [fingerprint, setFingerprint] = useState<string>()
  const trust = api.useMutation('post', '/servers/{id}/trust-new-key', {
    onSuccess: () => {
      setFingerprint(undefined)
      check()
    },
    onError: () => setFingerprint(undefined),
  })
  return (
    <details>
      <summary className="cursor-pointer">This server was installed again</summary>
      <form
        className="mt-4 flex max-w-lg flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          setFingerprint(formOf(event.currentTarget).fingerprint)
        }}
      >
        <p className="text-muted">
          It then has a new key, and Podnest does not sign in until you confirm it. Run this on the
          server itself, for example in the console of your host, and copy the part that starts with
          SHA256.
        </p>
        <Copy text="ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub" label="the command" />
        <Field
          label="Fingerprint of the new key"
          name="fingerprint"
          required
          autoCapitalize="none"
          autoComplete="off"
          placeholder="SHA256:…"
          error={trust.error}
        />
        <Problem error={trust.error} fields={['fingerprint']} />
        <Button type="submit" look="plain" disabled={trust.isPending} className="self-start">
          Trust new key
        </Button>
      </form>
      {fingerprint && (
        <Confirm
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
    </details>
  )
}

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
    <section aria-labelledby="give-back" className="flex flex-col items-start gap-3">
      <h2 id="give-back" className="font-medium">
        Give this server back
      </h2>
      <p className="text-muted">
        The cloud host deletes it. It stays in the list until the host confirms that, so look here
        again. Some hosts, such as Hostinger, only stop the renewal, and the server runs until the
        paid time is over.
      </p>
      <Button look="plain" onClick={() => setOpen(true)}>
        Give back
      </Button>
      {open && (
        <Confirm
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
    </section>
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
    <section aria-labelledby="remove" className="flex flex-col items-start gap-3">
      <h2 id="remove" className="font-medium">
        Remove this server
      </h2>
      <p className="text-muted">{text}</p>
      <Button look="plain" onClick={() => setOpen(true)}>
        Remove server
      </Button>
      {open && (
        <Confirm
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
        </Confirm>
      )}
    </section>
  )
}
