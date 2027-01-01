import { useState } from 'react'
import { api } from '../../api/client'
import { Button, Field, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { ownZone, zoneNames } from '../../ui/zones'
import { useRefresh } from '../projects/data'
import { hasParts } from '../projects/noun'
import { type At, changesOf, type Cron, isServer, placeOf, readForm } from './cron'

const ZONES = zoneNames()

const FIELDS = ['name', 'schedule', 'time_zone', 'command', 'user', 'limit_minutes']

type Props = { at: At; cron?: Cron; close: () => void }

/** Makes a scheduled job, or changes the given one. */
export function CronForm({ at, cron, close }: Props) {
  const several = hasParts(at)
  const refresh = useRefresh()
  // What the form began with. The list is read again while a person types.
  const [old] = useState(cron)
  const create = api.useMutation('post', at.crons, {
    onSuccess: async () => {
      await refresh()
      close()
    },
  })
  const change = api.useMutation('patch', `${at.crons}/{item}`, {
    onSuccess: async (answer) => {
      offerUndo(`${old?.name} was changed.`, answer)
      await refresh()
      close()
    },
  })
  const { error, isPending } = old ? change : create

  const send = (form: FormData) => {
    const filled = readForm(form)
    if (!old) return create.mutate({ params: { path: { id: at.id } }, body: filled })
    const body = changesOf(old, filled)
    if (Object.keys(body).length === 0) return close()
    change.mutate({ params: { path: { id: at.id, item: old.id } }, body })
  }

  return (
    <form
      className="flex max-w-md flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        send(new FormData(event.currentTarget))
      }}
    >
      <Field
        ref={focus}
        label="Name"
        name="name"
        required
        defaultValue={old?.name}
        placeholder={isServer(at) ? 'Clean up' : 'Send mails'}
        error={error}
      />
      {several && <Part projectId={at.id} chosen={old?.part} />}
      <TextArea
        label="Command"
        name="command"
        required
        rows={2}
        defaultValue={old?.command}
        placeholder={isServer(at) ? 'journalctl --vacuum-time=30d' : 'npm run mails'}
        hint={
          isServer(at)
            ? 'Runs as root on the server itself, in /bin/sh. It can change or delete everything there, also Podnest. Do not write a secret here.'
            : `Runs in the ${several ? 'container' : 'app'}, in /bin/sh. Everyone who may see the ${placeOf(at)} can read it, so use an env var for a secret.`
        }
        error={error}
      />
      {!isServer(at) && (
        <Field
          label="User (optional)"
          name="user"
          autoCapitalize="none"
          autoComplete="off"
          spellCheck={false}
          defaultValue={old?.user ?? ''}
          placeholder="www-data"
          hint="A name or number in the container. Empty means the one the container has."
          error={error}
        />
      )}
      <Field
        label="Schedule"
        name="schedule"
        required
        autoCapitalize="none"
        autoComplete="off"
        spellCheck={false}
        defaultValue={old?.schedule ?? '0 3 * * *'}
        hint="Minute, hour, day, month and weekday. 0 3 * * * is every day at 3:00, */15 * * * * is every 15 minutes."
        error={error}
      />
      <Field
        label="Time zone"
        name="time_zone"
        required
        autoCapitalize="none"
        autoComplete="off"
        spellCheck={false}
        defaultValue={old?.time_zone ?? ownZone()}
        suggestions={ZONES}
        error={error}
      />
      <Field
        label="Stop it after (minutes)"
        name="limit_minutes"
        type="number"
        required
        min={1}
        max={1440}
        defaultValue={old?.limit_minutes ?? 60}
        error={error}
      />
      <Check
        label="Run it late if it was missed"
        name="run_if_missed"
        defaultChecked={old?.run_if_missed}
        hint="Once, when Podnest is back after it was off. Otherwise it is skipped."
      />
      <Check
        label="May run beside itself"
        name="overlap"
        defaultChecked={old?.overlap}
        hint="Up to 4 at once. Otherwise a run is skipped while the one before goes on."
      />
      {!isServer(at) && at.kind !== 'database' && (
        <Check
          label="Run in a fresh copy"
          name="own_copy"
          defaultChecked={old?.own_copy}
          hint="A new container with the same env vars, volumes and limits, which is removed afterwards. A deploy does not cut off the job then."
        />
      )}
      {!isServer(at) && at.kind !== 'database' && (
        <Check
          label="Run without a shell"
          name="no_shell"
          defaultChecked={old?.no_shell}
          hint="For an image that has no /bin/sh. The command is a program with its arguments, such as /app report --all, and starts in a fresh copy of the container. Names such as $PORT are not replaced."
        />
      )}
      <Check label="Switched on" name="enabled" defaultChecked={old?.enabled ?? true} />
      <Problem error={error} fields={FIELDS} />
      <div className="flex gap-2">
        <Button type="submit" disabled={isPending}>
          {old ? 'Save' : 'Add job'}
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

/** The service in the Compose file that runs the command. */
function Part({ projectId, chosen }: { projectId: string; chosen?: string | null }) {
  const parts = api.useQuery('get', '/compose/{id}/services', {
    params: { path: { id: projectId } },
  })
  return (
    <Load query={parts}>
      {({ items }) => {
        const names = items.map(({ name }) => name)
        // One that a newer file does not have any more.
        if (chosen && !names.includes(chosen)) names.unshift(chosen)
        return names.length === 0 ? (
          // A project from Git, whose file was not read yet.
          <Field
            label="Service"
            name="part"
            required
            autoCapitalize="none"
            hint="The name in the Compose file, such as web."
          />
        ) : (
          <Select label="Service" name="part" defaultValue={chosen ?? undefined}>
            {names.map((name) => (
              <option key={name}>{name}</option>
            ))}
          </Select>
        )
      }}
    </Load>
  )
}
