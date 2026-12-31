import { useMutation } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { client } from '../../api/client'
import type { ImportProject } from '../../api/schema'
import { Button, Field, Panel, Problem } from '../../ui'
import { focus, Select } from '../../ui/fields'
import { BarActions } from '../../ui/Trail'
import { countInWords, previewOf } from '../import/found'
import { Beside, Frame, LAST_STEPS, type Teams } from '../import/Frame'
import { Items, Refused } from '../import/Items'
import { useRefresh } from '../projects/data'
import { useLookFirst } from './data'
import { readFile } from './plan'

const STEPS = [
  {
    title: 'Download the file',
    about:
      'In the settings of a project, on this or another Podnest. The values of secret env vars are not in it.',
  },
  ...LAST_STEPS,
]

export default function Import() {
  return <Frame from="podnest">{(teams) => <ImportFile teams={teams} />}</Frame>
}

function ImportFile({ teams }: { teams: Teams }) {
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
          <BarActions>
            <Button look="plain" disabled={run.changing} onClick={run.close}>
              Back
            </Button>
            <Button disabled={run.changing} onClick={run.confirm}>
              Import project
            </Button>
          </BarActions>
          <Panel>
            <p ref={focus} tabIndex={-1} className="font-medium outline-none">
              This creates {countInWords(seen.items)}.
            </p>
            <p className="text-muted">Nothing was created yet.</p>
          </Panel>
          <Refused error={run.changeProblem} />
          <Items {...seen} />
          {/* Again, because the list can be long. */}
          <Button className="self-start" disabled={run.changing} onClick={run.confirm}>
            Import project
          </Button>
        </>
      )}
      {/* It stays, so that nobody has to choose the file again after going back. */}
      <div hidden={seen !== undefined}>
        <Beside steps={STEPS}>
          <form
            aria-label="Import from Podnest"
            className="flex flex-col gap-4"
            onSubmit={(event) => {
              event.preventDefault()
              run.close()
              read.mutate(new FormData(event.currentTarget))
            }}
          >
            <Field label="File" name="file" type="file" accept=".json,application/json" required />
            <Field
              label="Name"
              name="name"
              hint="Empty means the name in the file."
              error={problem}
            />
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
        </Beside>
      </div>
    </>
  )
}
