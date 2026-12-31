import { useMutation } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { api, client } from '../../api/client'
import type { ImportProject } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { focus, Select } from '../../ui/fields'
import { countInWords, previewOf } from '../import/found'
import { Items } from '../import/Items'
import { useRefresh, useTeamsForNew } from '../projects/data'
import { Trail } from '../projects/tabs'
import { useLookFirst } from './data'
import { readFile } from './plan'

const steps = [
  { to: '/projects', title: 'Projects' },
  { to: '/import', title: 'Import' },
]

export default function Import() {
  const me = api.useQuery('get', '/me')
  const teams = useTeamsForNew()
  return (
    <div>
      <Trail steps={steps} />
      <Screen title="Import from Podnest">
        <Load query={me}>
          {() =>
            teams.length === 0 ? (
              <Empty>You may not create projects, so you cannot import any.</Empty>
            ) : (
              <ImportFile teams={teams} />
            )
          }
        </Load>
      </Screen>
    </div>
  )
}

function ImportFile({ teams }: { teams: { id: string; name: string }[] }) {
  const navigate = useNavigate()
  const refresh = useRefresh()
  const run = useLookFirst({
    send: (body: ImportProject, query) =>
      client.POST('/projects/import', { params: { query }, body }),
    text: (body) => `${body.name || body.export.name} was imported.`,
    done: async (id) => {
      await navigate({ to: `/projects/${id}` })
      await refresh()
    },
  })
  // A person can write secrets into the file, so it is not kept.
  const read = useMutation({
    gcTime: 0,
    mutationFn: async (form: FormData) => {
      const file = form.get('file') as File
      return {
        team_id: String(form.get('team_id') ?? teams[0]?.id),
        name: String(form.get('name')).trim() || null,
        export: readFile(await file.text()),
      }
    },
    onSuccess: (body) => run.look(body),
  })
  const problem = read.error ?? run.problem
  const seen = previewOf(run.seen?.answer)
  return (
    <>
      {seen && (
        <>
          <p ref={focus} tabIndex={-1}>
            This creates {countInWords(seen.items)}. Nothing was created yet.
          </p>
          <Items {...seen} />
          <Problem error={run.changeProblem} />
          <div className="flex gap-2">
            <Button disabled={run.changing} onClick={run.confirm}>
              Import project
            </Button>
            <Button look="plain" disabled={run.changing} onClick={run.close}>
              Back
            </Button>
          </div>
        </>
      )}
      {/* It stays, so that nobody has to choose the file again after going back. */}
      <form
        hidden={seen !== undefined}
        className={seen ? undefined : 'flex max-w-md flex-col gap-4'}
        onSubmit={(event) => {
          event.preventDefault()
          run.close()
          read.mutate(new FormData(event.currentTarget))
        }}
      >
        <p className="text-muted">
          You get the file in the settings of a project, on this or another Podnest. You first see
          what comes over, and nothing is deployed.
        </p>
        <Field label="File" name="file" type="file" accept=".json,application/json" required />
        <Field label="Name" name="name" hint="Empty means the name in the file." error={problem} />
        {teams.length > 1 && (
          <Select label="Team" name="team_id" error={problem}>
            {teams.map((team) => (
              <option key={team.id} value={team.id}>
                {team.name}
              </option>
            ))}
          </Select>
        )}
        <Problem error={problem} fields={teams.length > 1 ? ['name', 'team_id'] : ['name']} />
        <Button type="submit" className="self-start" disabled={read.isPending || run.looking}>
          Show what comes over
        </Button>
      </form>
    </>
  )
}
