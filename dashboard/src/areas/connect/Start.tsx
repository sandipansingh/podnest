import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { allows } from '../../api/access'
import { api, client } from '../../api/client'
import type { GithubForm } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Select } from '../../ui/fields'
import { rememberBack } from './back'
import { Way } from './Way'

/** `?team=` chooses the team, and `?next=` is the page to go on with afterwards. */
export default function Start() {
  const me = api.useQuery('get', '/me')
  return (
    <Load query={me}>
      {({ teams: roles }) => {
        const teams = new Map(
          roles
            .filter(({ id }) => allows(roles, 'connections.create', { team_id: id }))
            .map(({ id, name }) => [id, name]),
        )
        return teams.size === 0 ? (
          <Screen title="Connect GitHub">
            <Empty>Only an Owner of the team can connect GitHub.</Empty>
          </Screen>
        ) : (
          <Way
            make={<StartForm teams={[...teams]} />}
            choose={
              <p className="text-muted">
                You say which ones Podnest may read. New pushes can deploy by themselves.
              </p>
            }
          />
        )
      }}
    </Load>
  )
}

function StartForm({ teams }: { teams: [id: string, name: string][] }) {
  const [query] = useState(() => new URLSearchParams(window.location.search))
  const start = useMutation({
    mutationFn: async (asked: { team_id: string; organization?: string }) => {
      const { data } = await client.GET('/git/github/new', { params: { query: asked } })
      return data!
    },
    onSuccess: (form) => {
      rememberBack(query.get('next') ?? '')
      send(form)
    },
  })
  return (
    <form
      className="flex flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        const organization = String(form.get('organization') ?? '').trim()
        start.mutate({
          team_id: String(form.get('team_id') ?? teams[0]![0]),
          ...(organization && { organization }),
        })
      }}
    >
      <p className="text-muted">It belongs to you and works only for this Podnest.</p>
      {teams.length > 1 && (
        <Select label="Team" name="team_id" defaultValue={query.get('team') ?? undefined}>
          {teams.map(([id, name]) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </Select>
      )}
      <Field
        label="GitHub organization"
        name="organization"
        autoCapitalize="none"
        hint="Empty means your own account."
        error={start.error}
      />
      <Problem error={start.error} fields={['organization']} />
      <Button type="submit" className="self-start" disabled={start.isPending}>
        Continue on GitHub
      </Button>
    </form>
  )
}

/** GitHub takes this only as a real form, so the browser leaves the dashboard here. */
function send({ action, manifest }: GithubForm) {
  const form = document.createElement('form')
  form.method = 'post'
  form.action = action
  const field = document.createElement('input')
  field.type = 'hidden'
  field.name = 'manifest'
  field.value = manifest
  form.append(field)
  document.body.append(form)
  form.submit()
}
