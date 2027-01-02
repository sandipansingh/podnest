import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { AppSettings, GitPoll as Poll, Project, Service } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { When } from '../teams/parts'

type Props = { service: Service; project: Project }

/** Lets Podnest look for new commits itself, for Git hosts that cannot send it a message. */
export function GitPoll({ service, project }: Props) {
  const git = service.source?.kind === 'git' || service.source?.kind === 'github'
  const poll = api.useQuery(
    'get',
    '/services/{id}/git-poll',
    { params: { path: { id: service.id } } },
    // The time of the last look moves on by itself.
    { enabled: git, refetchInterval: ({ state }) => (state.data?.every_minutes ? 30_000 : false) },
  )
  if (!git) return null
  const settings = service.settings as Partial<AppSettings>
  return (
    <Section
      title="Without a webhook"
      about="For a repository without a connection, or a Podnest that its Git host cannot reach, such as at home or behind a VPN."
    >
      <Panel>
        {service.kind === 'app' && settings.deploy_by_hand && (
          <p className="mb-5">
            Podnest does not look now, because this app is deployed only when somebody presses
            Deploy.
          </p>
        )}
        <Load query={poll}>
          {(saved) => (
            // A new value from the server, for example after an undo, starts the form again.
            <Choice key={saved.every_minutes} service={service} project={project} saved={saved} />
          )}
        </Load>
      </Panel>
    </Section>
  )
}

function Choice({ service, project, saved }: Props & { saved: Poll }) {
  const before = saved.every_minutes ?? null
  const [minutes, setMinutes] = useState(before)
  const place = { ...service, team_id: project.team_id }
  const can = useCan()
  const mayEdit = can('services.update', place) && can('deploys.create', place)
  const refresh = useRefresh()
  const save = api.useMutation('put', '/services/{id}/git-poll', {
    onSuccess: async (answer) => {
      offerUndo(
        minutes ? 'Podnest looks for new commits now.' : 'Podnest does not look any more.',
        answer,
      )
      await refresh()
    },
  })
  // One that was switched on before the source changed can still be switched off.
  if (saved.cannot && before === null) return <p className="text-muted">{saved.cannot}</p>
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({ params: { path: { id: service.id } }, body: { every_minutes: minutes } })
      }}
    >
      <fieldset disabled={!mayEdit} className="flex max-w-2xl flex-col gap-5">
        <Select
          label="Look for new commits"
          name="every_minutes"
          value={minutes ?? ''}
          onChange={({ target }) => setMinutes(target.value ? Number(target.value) : null)}
          hint="Podnest asks the Git host and deploys what is new, with the same rules as for a push. Everyone who can push then decides what runs here."
          error={save.error}
        >
          <option value="">Never</option>
          <option value="5">Every 5 minutes</option>
          <option value="15">Every 15 minutes</option>
          <option value="60">Every hour</option>
        </Select>
        {before !== null && <LastLook saved={saved} />}
        <Problem error={save.error} fields={['every_minutes']} />
        {mayEdit && (
          <Button
            look="plain"
            type="submit"
            className="self-start"
            disabled={minutes === before || save.isPending}
          >
            Save
          </Button>
        )}
      </fieldset>
    </form>
  )
}

function LastLook({ saved }: { saved: Poll }) {
  if (saved.cannot) return <p className="text-building">{saved.cannot}</p>
  if (!saved.looked_at) return <p className="text-muted">The first look comes within a minute.</p>
  return (
    <output className="flex flex-col">
      <span className="text-muted">
        Last look: <When at={saved.looked_at} />
      </span>
      {saved.problem && (
        <span className="text-failed wrap-anywhere">
          It did not work. {saved.problem} Podnest tries again by itself, but less often.
        </span>
      )}
    </output>
  )
}
