import { History } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { KeptVersions as Kept, Project, Service } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { Box } from '../servers/parts'
import { numberIn } from './words'

type Props = { app: Service; project: Project }

/** How many earlier versions of an app stay on its server. */
export function KeptVersions({ app, project }: Props) {
  const query = api.useQuery('get', '/services/{id}/kept-versions', {
    params: { path: { id: app.id } },
  })
  return (
    <Box title="Earlier versions" icon={History}>
      <Load query={query}>
        {(saved) => <Form key={JSON.stringify(saved)} app={app} project={project} saved={saved} />}
      </Load>
    </Box>
  )
}

function Form({ app, project, saved }: Props & { saved: Kept }) {
  const mayEdit = useCan()('services.update', { ...app, team_id: project.team_id })
  const refresh = useRefresh()
  const before = saved.kept ? String(saved.kept) : ''
  const [text, setText] = useState(before)
  const usual = text.trim() === ''
  const wanted = usual ? null : numberIn(text, 1, 50)
  const { ask, pending, error, question } = useAskFirst<number | null>({
    title: 'Keep fewer versions?',
    action: 'Save',
    send: async (kept, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/kept-versions', { params, body: { kept } })).data
    },
    done: async (answer) => {
      offerUndo('The number of versions was saved.', answer)
      await refresh()
    },
  })
  return (
    <form
      className="flex max-w-120 flex-col items-start gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        if (wanted !== undefined) ask(wanted)
      }}
    >
      <p className="text-muted">
        You can go back at once to a version that is still on the server. The one before the live
        version always stays. If the disk gets too full, Podnest can delete older ones earlier.
      </p>
      <Field
        label="Versions to keep"
        name="kept"
        inputMode="numeric"
        autoComplete="off"
        placeholder={`${saved.usual}, as for all apps`}
        hint={`From 1 to 50. Empty keeps ${saved.usual}, as for all apps.`}
        disabled={!mayEdit}
        value={text}
        onChange={(event) => setText(event.target.value)}
      />
      <Problem error={error} />
      {text.trim() !== before && (
        <Button type="submit" look="plain" disabled={pending || wanted === undefined}>
          Save
        </Button>
      )}
      {question}
    </form>
  )
}
