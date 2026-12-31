import { useState } from 'react'
import { api } from '../../api/client'
import { Button, Field, Panel, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import type { Team } from './data'
import { type Group, newSettings, type Values } from './form'
import { ProviderFields } from './ProviderFields'

type Props = {
  groups: Group[]
  teams: Team[]
  close: () => void
  /** Called instead of `close` with the ID of the new connection. */
  done?: (id: string) => void
}

export function NewConnection({ groups, teams, close, done }: Props) {
  // A provider's ID is only unique within its kind.
  const options = groups.flatMap(({ kind, providers }) =>
    providers.map((provider) => ({ key: `${kind}/${provider.id}`, kind, provider })),
  )
  const [key, setKey] = useState('')
  const [team, setTeam] = useState(teams[0]?.id ?? '')
  const [name, setName] = useState('')
  const [values, setValues] = useState<Values>({})
  const refresh = useRefresh()
  // `gcTime` forgets the typed secrets when the form is closed.
  const create = api.useMutation('post', '/connections', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`${name.trim()} was saved.`, answer)
      await refresh()
      if (done && 'id' in answer) done(answer.id)
      else close()
    },
  })
  const chosen = options.find((option) => option.key === key)
  const fields = chosen?.provider.fields ?? []
  const { error } = create

  const choose = (next: string) => {
    create.reset()
    setKey(next)
    // A token of one provider must not reach another one.
    setValues({})
    const { provider: before } = chosen ?? {}
    if (name === '' || name === before?.name) {
      setName(options.find((option) => option.key === next)?.provider.name ?? '')
    }
  }

  return (
    <Panel>
      <form
        aria-label="New connection"
        className="flex max-w-lg flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          if (!chosen) return
          const { kind, provider } = chosen
          const settings = newSettings(fields, values)
          create.mutate({ body: { team_id: team, kind, provider: provider.id, name, settings } })
        }}
      >
        <Select
          ref={focus}
          label="Provider"
          required
          value={key}
          onChange={(event) => choose(event.target.value)}
        >
          <option value="" disabled>
            Choose one
          </option>
          {groups.map((group) => (
            <optgroup key={group.kind} label={group.title}>
              {group.providers.map((provider) => (
                <option key={provider.id} value={`${group.kind}/${provider.id}`}>
                  {provider.name}
                </option>
              ))}
            </optgroup>
          ))}
        </Select>
        {chosen && (
          <>
            {chosen.provider.experimental && (
              <p className="text-muted">
                Experimental: {chosen.provider.name} was not tried with a real account yet.
              </p>
            )}
            {teams.length > 1 && (
              <Select label="Team" value={team} onChange={(event) => setTeam(event.target.value)}>
                {teams.map((one) => (
                  <option key={one.id} value={one.id}>
                    {one.name}
                  </option>
                ))}
              </Select>
            )}
            <Field
              label="Name"
              name="name"
              hint="How your team will recognize it."
              required
              value={name}
              onChange={(event) => setName(event.target.value)}
              error={error}
            />
            <ProviderFields fields={fields} values={values} change={setValues} error={error} />
          </>
        )}
        <Problem error={error} fields={['name', ...fields.map((field) => field.id)]} />
        <div className="flex gap-2">
          <Button type="submit" disabled={!chosen || create.isPending}>
            Save connection
          </Button>
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
        </div>
      </form>
    </Panel>
  )
}
