import { useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../../api/client'
import { Field } from '../../ui'
import { Check, Select } from '../../ui/fields'
import type { Team } from '../connections/data'
import { FormWindow } from '../teams/parts'
import { useRefreshSandboxes } from './data'

type Props = {
  teams: Team[]
  /** Those that are allowed. Only known to who may read the settings. */
  images: string[] | undefined
  close: () => void
}

const FIELDS = ['team_id', 'image', 'memory_mb', 'minutes']

export function NewSandbox({ teams, images, close }: Props) {
  const [internet, setInternet] = useState(false)
  const refresh = useRefreshSandboxes()
  const navigate = useNavigate()
  const create = api.useMutation('post', '/sandboxes', {
    onSuccess: async (answer) => {
      close()
      await refresh()
      if ('id' in answer) {
        await navigate({ to: '/sandboxes/$sandboxId', params: { sandboxId: answer.id } })
      }
    },
  })
  const { error } = create
  return (
    <FormWindow
      title="New sandbox"
      action="Start sandbox"
      pending={create.isPending}
      error={error}
      fields={FIELDS}
      close={close}
      send={(form) => {
        const text = (name: string) => String(form.get(name) ?? '').trim()
        create.mutate({
          body: {
            team_id: text('team_id') || teams[0]!.id,
            image: text('image') || null,
            memory_mb: Number(text('memory_mb')),
            minutes: Number(text('minutes')),
            internet,
          },
        })
      }}
    >
      {teams.length > 1 && (
        <Select label="Team" name="team_id" error={error}>
          {teams.map(({ id, name }) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </Select>
      )}
      {images ? (
        <Select label="Image" name="image" error={error}>
          {images.map((image) => (
            <option key={image}>{image}</option>
          ))}
        </Select>
      ) : (
        <Field
          label="Image (optional)"
          name="image"
          autoCapitalize="none"
          spellCheck={false}
          hint="One that the owner of this Podnest allows. Empty means the first of them."
          error={error}
        />
      )}
      <div className="grid grid-cols-2 items-start gap-3">
        <Field
          label="Memory, MB"
          name="memory_mb"
          type="number"
          min={128}
          max={2048}
          defaultValue={512}
          required
          hint="Its files count too."
          error={error}
        />
        <Field
          label="Minutes"
          name="minutes"
          type="number"
          min={1}
          max={60}
          defaultValue={15}
          required
          hint="Then it ends."
          error={error}
        />
      </div>
      <Check
        label="It may use the internet"
        checked={internet}
        onChange={(event) => setInternet(event.target.checked)}
        hint={
          internet
            ? 'The code can then send out everything that is put into the sandbox.'
            : 'Without it, the sandbox has no network at all.'
        }
      />
    </FormWindow>
  )
}
