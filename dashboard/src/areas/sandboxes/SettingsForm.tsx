import { TriangleAlert } from 'lucide-react'
import { api } from '../../api/client'
import type { SandboxSettings } from '../../api/schema'
import { Field } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, Select, TextArea } from '../../ui/fields'
import { useServers } from '../servers/data'
import { FormWindow } from '../teams/parts'
import { useRefreshSandboxes } from './data'
import { settingsOf } from './words'

const FIELDS = ['server_id', 'per_team', 'at_once', 'images']

/** For the owner of the install. */
export function SettingsForm({ saved, close }: { saved: SandboxSettings; close: () => void }) {
  const servers = useServers()
  const refresh = useRefreshSandboxes()
  const save = api.useMutation('put', '/sandbox-settings', {
    onSuccess: async (answer, { body }) => {
      offerUndo(
        body.enabled === saved.enabled
          ? 'The settings of sandboxes were changed.'
          : `Sandboxes were switched ${body.enabled ? 'on' : 'off'}.`,
        answer,
      )
      close()
      await refresh()
    },
  })
  const { error } = save
  return (
    <FormWindow
      title="Settings of sandboxes"
      action="Save"
      pending={save.isPending}
      error={error}
      fields={FIELDS}
      close={close}
      send={(form) => save.mutate({ body: settingsOf(form, saved) })}
    >
      <p className="flex gap-3 rounded-md border border-line bg-panel px-4 py-3">
        <TriangleAlert size={20} className="shrink-0 text-building" />
        <span>
          An ordinary container shares the kernel of its server. Code that knows a hole in it can
          take over the server with everything on it. For code from strangers, install gVisor on the
          server, or better, use a server with nothing else on it.
        </span>
      </p>
      <Check label="Teams may start sandboxes" name="enabled" defaultChecked={saved.enabled} />
      <Check
        label="Only with gVisor"
        name="only_gvisor"
        defaultChecked={saved.only_gvisor}
        hint="No sandbox starts while the server does not have it."
      />
      {servers.data && servers.data.length > 1 && (
        <Select label="Server" name="server_id" defaultValue={saved.server_id} error={error}>
          {servers.data.map(({ id, name }) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </Select>
      )}
      <div className="grid grid-cols-2 items-start gap-3">
        <Field
          label="For each team"
          name="per_team"
          type="number"
          min={1}
          defaultValue={saved.per_team}
          required
          hint="At the same time."
          error={error}
        />
        <Field
          label="All together"
          name="at_once"
          type="number"
          min={1}
          defaultValue={saved.at_once}
          required
          hint="At the same time."
          error={error}
        />
      </div>
      <TextArea
        label="Allowed images"
        name="images"
        defaultValue={saved.images.join('\n')}
        required
        hint="One on each line. The first is used when nobody chooses."
        error={error}
      />
    </FormWindow>
  )
}
