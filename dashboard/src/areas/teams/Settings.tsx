import { useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { ApiError, api } from '../../api/client'
import type { Team } from '../../api/schema'
import { Button, Empty, Field, Panel, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { closeUndo } from '../../ui/undo'
import { useRefresh } from '../projects/data'
import { List, Row } from '../../ui/Table'
import { CodesForAll } from './CodesForAll'
import { Section } from './parts'

export default function Settings({ team }: { team: Team }) {
  const can = useCan()
  const place = { team_id: team.id }
  const [mayChange, mayDelete] = [can('teams.update', place), can('teams.delete', place)]
  if (!mayChange && !mayDelete) return <Empty>Only an Owner of this team can change it.</Empty>
  return (
    <>
      {mayChange && (
        <Section title="How the team looks">
          <Panel>
            <div className="grid items-start gap-x-12 gap-y-6 lg:grid-cols-2">
              <Rename key={team.name} team={team} />
              <LogoForm team={team} />
            </div>
          </Panel>
        </Section>
      )}
      {mayChange && can('sso.update', place) && <CodesForAll team={team} />}
      {mayDelete && <Delete team={team} />}
    </>
  )
}

function useChange(team: Team, text: string) {
  const refresh = useRefresh()
  const change = api.useMutation('patch', '/teams/{id}', {
    onSuccess: async (answer) => {
      offerUndo(text, answer)
      await refresh()
    },
  })
  const params = { path: { id: team.id } }
  return {
    ...change,
    save: (body: { name?: string; logo?: string | null }) => change.mutate({ params, body }),
  }
}

function Rename({ team }: { team: Team }) {
  const change = useChange(team, 'The team was renamed.')
  return (
    <form
      className="flex max-w-[30rem] flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        change.save({ name: String(new FormData(event.currentTarget).get('name')) })
      }}
    >
      <Field label="Name" name="name" required defaultValue={team.name} error={change.error} />
      <Problem error={change.error} fields={['name']} />
      <Button type="submit" look="plain" className="self-start" disabled={change.isPending}>
        Save
      </Button>
    </form>
  )
}

const LARGEST_LOGO = 150 * 1024

const read = (file: File) =>
  new Promise<string>((done, failed) => {
    const reader = new FileReader()
    reader.addEventListener('load', () => done(String(reader.result)))
    reader.addEventListener('error', () => failed(new Error('This file cannot be read.')))
    reader.readAsDataURL(file)
  })

function LogoForm({ team }: { team: Team }) {
  const change = useChange(team, 'The logo of the team was changed.')
  const [wrong, setWrong] = useState<Error>()
  const choose = async (file: File | undefined) => {
    setWrong(undefined)
    change.reset()
    if (!file) return
    if (file.size > LARGEST_LOGO) {
      setWrong(new ApiError('invalid', 'The logo is larger than 150 KB.', 'logo'))
      return
    }
    try {
      change.save({ logo: await read(file) })
    } catch (error) {
      setWrong(error as Error)
    }
  }
  return (
    <div className="flex max-w-[30rem] flex-col gap-4">
      {team.logo && (
        <img src={team.logo} alt={`Logo of ${team.name}`} className="h-12 self-start" />
      )}
      <Field
        // A new field after each change, so that the same file can be chosen again.
        key={team.logo}
        label="Logo"
        name="logo"
        type="file"
        accept="image/png,image/jpeg,image/webp"
        hint="PNG, JPEG or WebP, up to 150 KB. It is shown beside the team's name."
        disabled={change.isPending}
        error={wrong ?? change.error}
        className="text-muted file:mr-3 file:h-9 file:cursor-pointer file:rounded-md file:border file:border-line-strong/70 file:bg-raised file:px-3 file:font-medium file:text-text"
        onChange={(event) => choose(event.target.files?.[0])}
      />
      <Problem error={wrong ?? change.error} fields={['logo']} />
      {team.logo && (
        <Button
          look="danger-soft"
          className="self-start"
          disabled={change.isPending}
          onClick={() => change.save({ logo: null })}
        >
          Remove logo
        </Button>
      )}
    </div>
  )
}

function Delete({ team }: { team: Team }) {
  const [asking, setAsking] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/teams/{id}', {
    onSuccess: async () => {
      closeUndo()
      // First away from here, because this page is gone when it is read again.
      await navigate({ to: '/teams' })
      await refresh()
    },
  })
  return (
    <Section title="Delete this team">
      <List>
        <Row
          title={team.name}
          about="Only an empty team can be deleted: no projects, also not in the bin, and no servers."
        >
          <Button look="danger" onClick={() => setAsking(true)}>
            Delete team
          </Button>
        </Row>
      </List>
      {asking && (
        <Confirm
          look="danger"
          title={`Delete the team ${team.name} for good?`}
          action="Delete team for good"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: team.id } } })}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>
            It cannot be undone. Its members lose access, and its invites, roles, API keys and
            connections are gone.
          </p>
        </Confirm>
      )}
    </Section>
  )
}
